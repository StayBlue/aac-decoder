// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads the test sequences of ISO/IEC 14496-26:2024, from its electronic
//! annex, which is not distributed with the crate, and decodes them to its
//! reference waveforms: set `AAC_CONFORMANCE_DIR` to the directory that
//! holds its `compressedAdts`, `compressedMp4` and `referencesWav`; see the
//! crate's documentation. The `AudioSpecificConfig()` of each MP4 file is
//! taken from the output of `ffprobe -show_streams -show_data`, which must
//! be on the path.
//!
//! Each sequence is held to what its name says of it, by the conventions of
//! clause 6.1 (Tables 2 and 3). The sequences of a tool the decoder does
//! not implement are skipped and listed.

use std::path::{Path, PathBuf};
use std::process::Command;

use aac_decoder::adts::{self, Frame, RawDataBlocks};
use aac_decoder::internals::{Config, RawDataBlock, SamplingFrequency, adts_blocks};
use aac_decoder::{AudioSpecificConfig, Decoder, Error, Ps, Sbr, Unsupported};

fn annex() -> PathBuf {
    let dir = std::env::var_os("AAC_CONFORMANCE_DIR")
        .expect("AAC_CONFORMANCE_DIR names the directory of the test sequences");
    PathBuf::from(dir)
}

/// The files under `dir` with the extension `extension`, by path.
fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == extension) {
                found.push(path);
            }
        }
    }
    found.sort();
    assert!(
        !found.is_empty(),
        "no .{extension} files under {}",
        dir.display()
    );
    found
}

fn stem(path: &Path) -> &str {
    path.file_stem().unwrap().to_str().unwrap()
}

/// The sampling frequency of `<fs>` in a file name (clause 6.1).
fn fs(code: &str) -> Option<u32> {
    let hz = match code {
        "08" => 8_000,
        "11" => 11_025,
        "12" => 12_000,
        "16" => 16_000,
        "22" => 22_050,
        "24" => 24_000,
        "32" => 32_000,
        "44" => 44_100,
        "48" => 48_000,
        "64" => 64_000,
        "88" => 88_200,
        "96" => 96_000,
        _ => return None,
    };
    Some(hz)
}

/// Every frame of every ADTS sequence of AAC LC (`al<coreSetup>_<fs>`) is
/// read, at the sequence's sampling frequency, up to the end of the file;
/// those of other object types are refused as such.
#[test]
fn adts_sequences_are_read_to_their_end() {
    let mut skipped = Vec::new();
    for path in files(&annex().join("compressedAdts"), "adts") {
        let name = stem(&path);
        let data = std::fs::read(&path).unwrap();
        if !name.starts_with("al") {
            // AAC LTP, `ap`, the one other type among them.
            let error = Frame::parse(&data).unwrap_err();
            assert!(matches!(error, Error::Unsupported(_)), "{name}: {error:?}");
            skipped.push(format!("{name}: {error}"));
            continue;
        }
        let hz = fs(name.rsplit('_').next().unwrap()).unwrap();
        let mut rest = data.as_slice();
        let mut frames = 0;
        while !rest.is_empty() {
            let frame =
                Frame::parse(rest).unwrap_or_else(|e| panic!("{name}, frame {frames}: {e}"));
            assert_eq!(frame.header().sample_rate(), hz, "{name}");
            assert_eq!(adts::Header::parse(rest).as_ref(), Ok(frame.header()));
            rest = &rest[frame.header().frame_length()..];
            frames += 1;
        }
        eprintln!("{name}: {frames} frames");
    }
    eprintln!("skipped: {skipped:#?}");
}

/// Every `raw_data_block()` of every ADTS sequence of AAC LC is read to the
/// end of the frame, and the CRC of each protected frame matches.
#[test]
fn raw_data_blocks_of_adts_sequences() {
    let mut protected = 0;
    for path in files(&annex().join("compressedAdts"), "adts") {
        let name = stem(&path);
        if !name.starts_with("al") {
            continue;
        }
        let data = std::fs::read(&path).unwrap();
        let (mut rest, mut frames, mut elements) = (data.as_slice(), 0, 0);
        while !rest.is_empty() {
            let frame = Frame::parse(rest).unwrap();
            let blocks =
                adts_blocks(&frame).unwrap_or_else(|e| panic!("{name}, frame {frames}: {e}"));
            if let RawDataBlocks::Single {
                crc_check: Some(_), ..
            } = frame.raw_data_blocks()
            {
                protected += 1;
            }
            elements += blocks.iter().map(|b| b.elements.len()).sum::<usize>();
            rest = &rest[frame.header().frame_length()..];
            frames += 1;
        }
        eprintln!("{name}: {frames} frames, {elements} channel elements");
    }
    eprintln!("{protected} frames with a CRC");
    assert!(protected > 0);
}

/// An audio stream of an MP4 file, as ffprobe gives it.
struct Stream {
    file: PathBuf,
    index: String,
    codec_name: String,
    extradata: Vec<u8>,
}

/// The audio streams of each file, from `ffprobe`, run on several at once.
fn probe(files: &[PathBuf]) -> Vec<Stream> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunk = files.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let probes: Vec<_> = (files.chunks(chunk))
            .map(|files| {
                scope.spawn(|| files.iter().flat_map(|f| probe_file(f)).collect::<Vec<_>>())
            })
            .collect();
        probes.into_iter().flat_map(|p| p.join().unwrap()).collect()
    })
}

fn probe_file(file: &Path) -> Vec<Stream> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_streams",
            "-show_data",
        ])
        .arg(file)
        .output()
        .expect("ffprobe runs");
    let text = String::from_utf8_lossy(&output.stdout);
    let mut streams = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line == "[STREAM]" {
            streams.push(Stream {
                file: file.to_owned(),
                index: String::new(),
                codec_name: String::new(),
                extradata: Vec::new(),
            });
        } else if let Some(index) = line.strip_prefix("index=") {
            streams.last_mut().unwrap().index = index.to_owned();
        } else if let Some(name) = line.strip_prefix("codec_name=") {
            streams.last_mut().unwrap().codec_name = name.to_owned();
        } else if line == "extradata=" {
            streams.last_mut().unwrap().extradata = hex_dump(&mut lines);
        }
    }
    streams
}

/// The bytes of a hex dump of ffprobe's `-show_data`, up to the line that
/// ends it: `00000000: 1210 56e5 9800                ..V...`.
fn hex_dump<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for line in lines {
        let Some((_, dump)) = line.split_once(": ") else {
            break;
        };
        let hex: String = dump.split("  ").next().unwrap().split(' ').collect();
        bytes.extend(
            (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()),
        );
    }
    bytes
}

/// The packets of `stream`, from `ffprobe -show_packets -show_data`.
fn packets(stream: &Stream) -> Vec<Vec<u8>> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", &stream.index])
        .args(["-show_packets", "-show_data"])
        .arg(&stream.file)
        .output()
        .expect("ffprobe runs");
    let text = String::from_utf8_lossy(&output.stdout);
    let mut packets = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line == "data=" {
            packets.push(hex_dump(&mut lines));
        }
    }
    packets
}

/// What a name of clause 6.1 says of an SBR sequence,
/// `al_sbr_<tool>_<fs>_<nchan>[_fsaac<fs>][_sig<sig>]`: the output's
/// sampling frequency, the core's, its channels, and its signalling.
struct SbrName {
    output: u32,
    core: u32,
    channels: usize,
    sig: Option<u32>,
}

fn sbr_name(name: &str) -> SbrName {
    // The tool may take two parts, as `esbr_00`; the frequency follows.
    let parts: Vec<&str> = name.split('_').skip(2).collect();
    let at = parts.iter().position(|p| fs(p).is_some()).unwrap();
    let output = fs(parts[at]).unwrap();
    let channels = match parts[at + 1] {
        "5.1" => 6,
        "6.1Sur" => 7,
        "7.1Sur" | "7.1Top" | "7.1TopPCE" => 8,
        n => n.parse().unwrap(),
    };
    let mut core = output / 2;
    let mut sig = None;
    for part in &parts[at + 2..] {
        if let Some(code) = part.strip_prefix("fsaac") {
            core = fs(code).unwrap();
        } else if let Some(n) = part.strip_prefix("sig") {
            sig = Some(n.parse().unwrap());
        }
    }
    SbrName {
        output,
        core,
        channels,
        sig,
    }
}

/// The `AudioSpecificConfig()` of each MP4 sequence of AAC is read: as
/// valid, or as of something the decoder does not decode, and those of AAC
/// LC, with SBR and PS, as their names describe them.
#[test]
fn audio_specific_configs_of_mp4_sequences() {
    let streams = probe(&files(&annex().join("compressedMp4"), "mp4"));
    let (mut read, mut checked) = (0, 0);
    let mut skipped = Vec::new();
    let mut unsupported = std::collections::BTreeMap::<String, usize>::new();
    for stream in streams.iter().filter(|s| s.codec_name == "aac") {
        let name = stem(&stream.file);
        if stream.extradata.is_empty() {
            // ffprobe names the codec of other object types, as TTSI, so,
            // without a configuration.
            assert!(!name.starts_with("al"), "{name}: no AudioSpecificConfig()");
            continue;
        }
        let config = match AudioSpecificConfig::parse(&stream.extradata) {
            Ok(config) => config,
            Err(Error::Unsupported(Unsupported::FrameLength(960))) => {
                skipped.push(name);
                continue;
            }
            Err(Error::Unsupported(why)) => {
                // Not a sequence of AAC LC (Table 2), nor of SBR or PS over
                // it.
                assert!(!name.starts_with("al"), "{name}: {why}");
                *unsupported.entry(why.to_string()).or_default() += 1;
                continue;
            }
            Err(e) => panic!("{name}: {e} in {:02x?}", stream.extradata),
        };
        read += 1;
        if name.starts_with("al_sbr_ps") {
            assert!(
                matches!(config.sbr(), Sbr::Present { .. } | Sbr::Unsignalled),
                "{name}"
            );
            if name.contains("_sig") {
                assert_eq!(config.ps(), Ps::Present, "{name}");
            }
            checked += 1;
        } else if name.starts_with("al_sbr") {
            let expected = sbr_name(name);
            assert_eq!(config.sample_rate(), expected.core, "{name}");
            assert_eq!(config.channels(), expected.channels, "{name}");
            match config.sbr() {
                Sbr::Present { sample_rate } => assert_eq!(sample_rate, expected.output, "{name}"),
                Sbr::Unsignalled => assert!(expected.sig.is_none_or(|s| s == 0), "{name}"),
                Sbr::Absent => panic!("{name}: SBR absent"),
            }
            if expected.sig.is_some_and(|s| s > 0) {
                assert!(matches!(config.sbr(), Sbr::Present { .. }), "{name}");
            }
            checked += 1;
        } else if name.starts_with("al") {
            // al<coreSetup>_<fs>
            let hz = fs(name.rsplit('_').next().unwrap()).unwrap();
            assert_eq!(config.sample_rate(), hz, "{name}");
            assert!(!matches!(config.sbr(), Sbr::Present { .. }), "{name}");
            checked += 1;
        }
    }
    eprintln!("read {read} configurations, {checked} of them against their names");
    eprintln!("unsupported: {unsupported:#?}");
    eprintln!("skipped, of 960 samples a frame: {skipped:#?}");
    // Of the 471 sequences of AAC LC, with SBR and PS.
    assert_eq!((checked, skipped.len()), (269, 202));
}

/// Every packet of every MP4 sequence of AAC LC, with SBR and PS, is read
/// as one `raw_data_block()`, whole.
#[test]
fn raw_data_blocks_of_mp4_sequences() {
    let streams = probe(&files(&annex().join("compressedMp4"), "mp4"));
    let streams: Vec<(&Stream, AudioSpecificConfig)> = (streams.iter())
        .filter(|s| s.codec_name == "aac")
        .filter_map(|s| Some((s, AudioSpecificConfig::parse(&s.extradata).ok()?)))
        .collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<(String, usize, usize, Vec<String>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut results = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((stream, asc)) = streams.get(i) else {
                            break results;
                        };
                        let config = Config {
                            frequency: SamplingFrequency::for_rate(asc.sample_rate()),
                        };
                        let (mut sbr, mut errors) = (0, Vec::new());
                        let packets = packets(stream);
                        for (i, packet) in packets.iter().enumerate() {
                            match RawDataBlock::read(packet, config, None) {
                                Ok(block) if block.len == packet.len() => sbr += block.sbr.len(),
                                Ok(block) => errors.push(format!(
                                    "packet {i}: {} of {} bytes",
                                    block.len,
                                    packet.len()
                                )),
                                Err(e) => errors.push(format!("packet {i}: {e}")),
                            }
                        }
                        let name = stem(&stream.file).to_owned();
                        results.push((name, packets.len(), sbr, errors));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    let (mut packets, mut failed) = (0, 0);
    for (name, count, sbr, errors) in &results {
        packets += count;
        if !errors.is_empty() {
            failed += 1;
            eprintln!(
                "{name}: {} of {count} packets: {:?}",
                errors.len(),
                &errors[..errors.len().min(3)]
            );
        } else if name.starts_with("al_sbr") {
            assert!(*sbr > 0, "{name}: no SBR payload");
        }
    }
    eprintln!("{} sequences, {packets} packets", results.len());
    assert_eq!(failed, 0);
    // The 269 sequences of AAC LC, with SBR and PS, of 1024 samples a frame
    // (Table 2), and 91 streams of AAC LC in the sequences of systems,
    // `Abv3`.
    let lc = results.iter().filter(|r| r.0.starts_with("al")).count();
    assert_eq!((lc, results.len() - lc), (269, 91));
}

/// A reference waveform: its channels, sampling frequency, and samples,
/// interleaved, at full scale 1.0.
struct Wav {
    channels: usize,
    sample_rate: u32,
    samples: Vec<f64>,
}

/// Reads the WAV file at `path`, of integer PCM samples of 16 to 32 bits.
fn read_wav(path: &Path) -> Wav {
    let data = std::fs::read(path).unwrap();
    assert!(
        &data[..4] == b"RIFF" && &data[8..12] == b"WAVE",
        "{}",
        path.display()
    );
    let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let (mut channels, mut sample_rate, mut bits) = (0, 0, 0);
    let mut at = 12;
    while at + 8 <= data.len() {
        let len = u32_at(at + 4) as usize;
        let body = at + 8;
        match &data[at..at + 4] {
            b"fmt " => {
                // WAVE_FORMAT_PCM, or WAVE_FORMAT_EXTENSIBLE.
                assert!(matches!(u16_at(body), 1 | 0xfffe), "{}", path.display());
                channels = usize::from(u16_at(body + 2));
                sample_rate = u32_at(body + 4);
                bits = usize::from(u16_at(body + 14));
            }
            b"data" => {
                let bytes = bits / 8;
                let end = (body + len).min(data.len());
                let scale = 2f64.powi(bits as i32 - 1);
                let samples = (data[body..end].chunks_exact(bytes))
                    .map(|s| {
                        // Sign-extend from the top byte.
                        let mut word = [0u8; 4];
                        word[4 - bytes..].copy_from_slice(s);
                        f64::from(i32::from_le_bytes(word) >> (32 - bits)) / scale
                    })
                    .collect();
                return Wav {
                    channels,
                    sample_rate,
                    samples,
                };
            }
            _ => {}
        }
        at = body + len + len % 2;
    }
    panic!("{}: no data chunk", path.display());
}

/// `f` of each of `items`, on several threads at once, in no order.
fn in_parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut results = Vec::new();
                    while let Some(item) =
                        items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        results.push(f(item));
                    }
                    results
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    })
}

/// How a decoder's output differs from a reference waveform: the RMS of the
/// difference and its largest magnitude, at full scale 1.0 (clause
/// 7.1.2.2.1).
#[derive(Debug)]
struct Difference {
    rms: f64,
    max: f64,
}

impl Difference {
    fn of(output: &[f64], reference: &[f64]) -> Self {
        let (mut sum, mut max) = (0.0, 0.0f64);
        for (&x, &y) in output.iter().zip(reference) {
            let d = x - y;
            sum += d * d;
            max = max.max(d.abs());
        }
        Self {
            rms: (sum / reference.len() as f64).sqrt(),
            max,
        }
    }

    /// Whether it meets the "RMS/LSB Measurement" at an accuracy of `k`
    /// bits: an RMS below `2^-(K-1) / sqrt(12)`, and a magnitude of at most
    /// `2^-(K-2)` (clause 7.1.2.2.1).
    fn meets(&self, k: i32) -> bool {
        self.rms < 2f64.powi(-(k - 1)) / 12f64.sqrt() && self.max <= 2f64.powi(-(k - 2))
    }
}

/// The samples of each channel of a decoder's output before the reference
/// waveforms of most MP4 sequences of AAC LC start: two blocks.
const REFERENCES_LATE: usize = 2 * aac_decoder::BLOCK_SAMPLES;

/// The reference waveform of the sequence `name`, of the configuration
/// `config`: one file of all its channels, or one file of each, named by
/// its speaker (`f00`, `fh01`, `s00`, `b00`, `l00`), in the order of the
/// decoder's output.
fn reference(annex: &Path, name: &str, config: &AudioSpecificConfig) -> Wav {
    reference_in(&annex.join("referencesWav"), name, config)
}

/// The reference waveform `name` in `dir`, as [`reference`] finds it.
fn reference_in(dir: &Path, name: &str, config: &AudioSpecificConfig) -> Wav {
    let whole = dir.join(format!("{name}.wav"));
    if whole.exists() {
        return read_wav(&whole);
    }
    // The variants of al22 share their references.
    let base = match name.split_once("_chCfg") {
        Some((setup, rest)) => format!("{setup}_{}", rest.rsplit('_').next().unwrap()),
        None => name.to_owned(),
    };
    // The speakers of a program_config_element() are in the output front,
    // side, back, then LFE, a pair of front heights among the front ones,
    // after the others; those of a channel configuration in the order of
    // its elements, which in configuration 14 (Table 1.23 of ISO/IEC
    // 14496-3) put the front heights last.
    let groups: &[&str] = match config.program_config() {
        None if config.channel_configuration() == 14 => &["f", "s", "b", "l", "fh"],
        _ => &["f", "fh", "s", "b", "l"],
    };
    let mut channels = Vec::new();
    for group in groups {
        for i in 0.. {
            let path = dir.join(format!("{base}_{group}{i:02}.wav"));
            // The front heights count from 1.
            if !path.exists() {
                if i == 0 {
                    continue;
                }
                break;
            }
            let wav = read_wav(&path);
            assert_eq!(wav.channels, 1, "{}", path.display());
            channels.push(wav);
        }
    }
    assert!(!channels.is_empty(), "{name}: no reference");
    let len = channels.iter().map(|c| c.samples.len()).min().unwrap();
    Wav {
        channels: channels.len(),
        sample_rate: channels[0].sample_rate,
        samples: (0..len)
            .flat_map(|n| channels.iter().map(move |c| c.samples[n]))
            .collect(),
    }
}

/// A complex value, for the analyses of PNS.
#[derive(Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

/// The DFT of `x`, whose length is a power of two (radix 2, in place).
fn dft(x: &mut [Complex]) {
    let n = x.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            x.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * std::f64::consts::PI / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (sin, cos) = (angle * k as f64).sin_cos();
                let (a, b) = (x[start + k], x[start + k + len / 2]);
                let t = Complex {
                    re: b.re * cos - b.im * sin,
                    im: b.re * sin + b.im * cos,
                };
                x[start + k] = Complex {
                    re: a.re + t.re,
                    im: a.im + t.im,
                };
                x[start + k + len / 2] = Complex {
                    re: a.re - t.re,
                    im: a.im - t.im,
                };
            }
        }
        len *= 2;
    }
}

/// The energies of `signal` in each scalefactor band of `swb_offset`, of
/// each window of an `n`-point DFT, with a Hann window and an overlap of
/// half (clause 7.1.2.2.4, PNS-1 and PNS-2): by band, then by window.
fn band_energies(signal: &[f64], n: usize, swb_offset: &[u16]) -> Vec<Vec<f64>> {
    let hann: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos())
        .collect();
    let bands = swb_offset.len() - 1;
    let mut energies = vec![Vec::new(); bands];
    let mut x = vec![Complex::default(); n];
    for start in (0..signal.len().saturating_sub(n - 1)).step_by(n / 2) {
        for (x, (&s, &w)) in x.iter_mut().zip(signal[start..].iter().zip(&hann)) {
            *x = Complex { re: s * w, im: 0.0 };
        }
        dft(&mut x);
        for (sfb, energies) in energies.iter_mut().enumerate() {
            let lines = usize::from(swb_offset[sfb])..usize::from(swb_offset[sfb + 1]);
            energies.push(x[lines].iter().map(|x| x.re * x.re + x.im * x.im).sum());
        }
    }
    energies
}

/// The mean and the standard deviation of `x`.
fn mean_and_deviation(x: &[f64]) -> (f64, f64) {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    let variance = x.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / x.len() as f64;
    (mean, variance.sqrt())
}

/// PNS-1, or PNS-2 at the short windows' DFT and bands (clause 7.1.2.2.4):
/// in each scalefactor band, the ratio of the mean energies of `output` and
/// `reference` within 0.4 dB, and of their standard deviations over time
/// within 0.8 dB. Gives the largest of each, in dB, and whether both pass.
fn spectral_pns(
    output: &[f64],
    reference: &[f64],
    fs: SamplingFrequency,
    short: bool,
) -> (f64, f64, bool) {
    let (n, swb_offset) = match short {
        false => (2048, aac_decoder::internals::swb_offsets(fs, false)),
        true => (256, aac_decoder::internals::swb_offsets(fs, true)),
    };
    let ours = band_energies(output, n, swb_offset);
    let theirs = band_energies(reference, n, swb_offset);
    let (mut means, mut deviations) = (0.0f64, 0.0f64);
    for (ours, theirs) in ours.iter().zip(&theirs) {
        let (our_mean, our_deviation) = mean_and_deviation(ours);
        let (their_mean, their_deviation) = mean_and_deviation(theirs);
        // Spec gap: the clause gives the ratios in dB without saying of
        // what quantity; both are of energies, a power, and taken as 10
        // log10 of the ratio.
        means = means.max((10.0 * (our_mean / their_mean).log10()).abs());
        deviations = deviations.max((10.0 * (our_deviation / their_deviation).log10()).abs());
    }
    (means, deviations, means <= 0.4 && deviations <= 0.8)
}

/// PNS-3 (clause 7.1.2.2.4): the energies of `output` and `reference` in
/// blocks of 1024/16 samples from the first frame, whose ratio is within
/// 5 dB in 91 % of the blocks and 10 dB in 99 %. Gives the fractions within
/// each, and whether both pass.
fn temporal_pns(output: &[f64], reference: &[f64]) -> (f64, f64, bool) {
    let energy = |x: &[f64]| x.iter().map(|x| x * x).sum::<f64>();
    let blocks: Vec<f64> = (output.chunks_exact(64).zip(reference.chunks_exact(64)))
        .map(|(ours, theirs)| match (energy(ours), energy(theirs)) {
            // Spec gap: the ratio of two silent blocks is taken as 1.
            (0.0, 0.0) => 0.0,
            (ours, theirs) => (10.0 * (ours / theirs).log10()).abs(),
        })
        .collect();
    let within = |db: f64| blocks.iter().filter(|&&r| r <= db).count() as f64 / blocks.len() as f64;
    let (five, ten) = (within(5.0), within(10.0));
    (five, ten, five >= 0.91 && ten >= 0.99)
}

/// The test procedure that Table 26 names for an `al` sequence.
fn procedure(name: &str) -> &'static str {
    match &name[..4] {
        "al18" => "PNS-1",
        "al19" => "PNS-2/3",
        _ => "RMS",
    }
}

/// The MP4 sequences of AAC LC alone (`al<coreSetup>_<fs>`, Table 2) decode
/// to their reference waveforms, as the test procedures of Table 26 name:
/// "RMS" at 16 bits for `al00` (clause 7.4.2.2), and those of PNS for
/// `al18` and `al19`. Those with no test procedure are held to the RMS
/// test, as clause 7.4.2.3 recommends. Those of frames of 960 samples are
/// skipped and listed.
#[test]
fn al_sequences_decode_to_their_reference_waveforms() {
    let annex = annex();
    let files: Vec<PathBuf> = files(&annex.join("compressedMp4"), "mp4")
        .into_iter()
        .filter(|f| {
            let name = stem(f);
            // Not al960, of frames of 960 samples.
            name.starts_with("al")
                && name.as_bytes().get(2).is_some_and(u8::is_ascii_digit)
                && !name.starts_with("al960")
        })
        .collect();
    let streams = probe(&files);
    let results = in_parallel(&streams, |stream| {
        let name = stem(&stream.file).to_owned();
        let config = match AudioSpecificConfig::parse(&stream.extradata) {
            Ok(config) => config,
            Err(Error::Unsupported(Unsupported::FrameLength(960))) => return (name, None),
            Err(e) => panic!("{name}: {e}"),
        };
        let mut decoder = Decoder::new(&config);
        let mut output = Vec::new();
        let mut channels = 0;
        for (i, packet) in packets(stream).iter().enumerate() {
            let samples = decoder
                .decode(packet)
                .unwrap_or_else(|e| panic!("{name}, packet {i}: {e}"));
            channels = samples.channels();
            assert!(!samples.sbr() && !samples.ps(), "{name}, packet {i}");
            output.extend_from_slice(samples.interleaved());
        }
        let reference = reference(&annex, &name, &config);
        assert_eq!(reference.channels, channels, "{name}");
        assert_eq!(reference.sample_rate, config.sample_rate(), "{name}");
        // Spec gap: ISO/IEC 14496-26 does not say where in a decoder's
        // output the reference waveform starts. It is taken to end where
        // the output does, which places its start at the output's, or two
        // blocks in, as most of the references are made: with that, every
        // sequence matches.
        let offset = output.len() - reference.samples.len();
        assert!(
            [0, REFERENCES_LATE * channels].contains(&offset),
            "{name}: {offset} samples of output before the reference"
        );
        let output = &output[offset..];
        let output: Vec<f64> = output.iter().map(|&x| f64::from(x)).collect();
        let fs = SamplingFrequency::for_rate(config.sample_rate());
        let (report, pass) = match procedure(&name) {
            "PNS-1" => {
                let (means, deviations, pass) =
                    spectral_pns(&output, &reference.samples, fs, false);
                (
                    format!("PNS-1: means {means:.3} dB, deviations {deviations:.3} dB"),
                    pass,
                )
            }
            "PNS-2/3" => {
                let (means, deviations, pns2) = spectral_pns(&output, &reference.samples, fs, true);
                let (five, ten, pns3) = temporal_pns(&output, &reference.samples);
                let report = format!(
                    "PNS-2: means {means:.3} dB, deviations {deviations:.3} dB; \
                     PNS-3: {five:.4} within 5 dB, {ten:.4} within 10 dB"
                );
                (report, pns2 && pns3)
            }
            _ => {
                // The references, of 24-bit integers, saturate at full
                // scale, which the decoder's output may pass.
                let top = 1.0 - 2f64.powi(-23);
                let output: Vec<f64> = output.iter().map(|x| x.clamp(-1.0, top)).collect();
                let difference = Difference::of(&output, &reference.samples);
                (format!("{difference:?}"), difference.meets(16))
            }
        };
        (name, Some((report, pass)))
    });
    let mut results = results;
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let mut skipped = Vec::new();
    let mut failed = Vec::new();
    let mut passed = Vec::new();
    for (name, result) in results {
        match result {
            Some((report, pass)) => {
                eprintln!("{name}: {report}");
                match pass {
                    true => passed.push(name),
                    false => failed.push(name),
                }
            }
            None => skipped.push(name),
        }
    }
    eprintln!(
        "skipped, of 960 samples a frame: {} sequences: {skipped:?}",
        skipped.len()
    );
    eprintln!("passed: {} sequences", passed.len());
    assert!(failed.is_empty(), "failed: {failed:?}");
    assert_eq!(passed.len(), 180);
}

/// The samples of an MP4 sequence, interleaved, their channels and their
/// sampling frequency, and the packets that SBR, and parametric stereo,
/// gave the samples of.
struct Decoded {
    output: Vec<f32>,
    channels: usize,
    sample_rate: u32,
    packets: usize,
    sbr: usize,
    ps: usize,
}

/// Decodes the packets of the MP4 sequence `stream` of `name`, of
/// `config`.
fn decode_stream(stream: &Stream, config: &AudioSpecificConfig, name: &str) -> Decoded {
    let mut decoder = Decoder::new(config);
    let packets = packets(stream);
    let mut decoded = Decoded {
        output: Vec::new(),
        channels: 0,
        sample_rate: 0,
        packets: packets.len(),
        sbr: 0,
        ps: 0,
    };
    for (i, packet) in packets.iter().enumerate() {
        let samples = decoder
            .decode(packet)
            .unwrap_or_else(|e| panic!("{name}, packet {i}: {e}"));
        decoded.channels = samples.channels();
        decoded.sample_rate = samples.sample_rate();
        decoded.sbr += usize::from(samples.sbr());
        decoded.ps += usize::from(samples.ps());
        decoded.output.extend_from_slice(samples.interleaved());
    }
    decoded
}

/// The largest difference of `output` from `reference`, and the RMS of the
/// difference, in units of 16-bit PCM samples, with `output` clamped to the
/// references' range: of 24-bit integers, they saturate at full scale,
/// which the decoder's output may pass.
fn sbr_difference(output: &[f32], reference: &Wav) -> (f64, f64) {
    let top = 1.0 - 2f64.powi(-23);
    let output: Vec<f64> = (output.iter())
        .map(|&x| f64::from(x).clamp(-1.0, top))
        .collect();
    let difference = Difference::of(&output, &reference.samples);
    (difference.max * 32768.0, difference.rms * 32768.0)
}

/// The limits of Table 92 on the largest difference and the RMS of the
/// difference from the reference, in units of 16-bit PCM samples (clause
/// 7.17.2.2), of the SBR sequences of `tool`; those with none are held to
/// the tightest, of `qmf`.
fn sbr_limits(tool: &str) -> (f64, f64) {
    match tool {
        "e" => (90.0, 2.0),
        "gh" => (51.0, 1.5),
        "i" => (36.0, 3.4),
        "s" => (120.0, 1.9),
        _ => (5.0, 1.4),
    }
}

/// The MP4 sequences of SBR (`al_sbr_<tool>_<fs>_<nchan>`, Table 92)
/// decode to the reference waveforms of the high quality SBR tool
/// (`al_sbr_hq_*`, or `al_sbr_gen_*`), within the limits of Table 92, or
/// within those of `qmf`, the tightest, where it gives none. Those of tools
/// the decoder does not decode, or without a reference, are skipped and
/// listed.
//
// The procedure of clause 7.17.2.2 compares the output with that of an
// internal reference SBR decoder, which this test does not have; the
// reference waveforms, "for reference only", stand in for it.
#[test]
fn sbr_sequences_decode_to_their_reference_waveforms() {
    let annex = annex();
    let mut skipped = Vec::new();
    let files: Vec<PathBuf> = files(&annex.join("compressedMp4"), "mp4")
        .into_iter()
        .filter(|f| {
            let name = stem(f);
            if !name.starts_with("al_sbr") {
                return false;
            }
            // Parametric stereo, of its own test, and enhanced SBR, of no
            // reference waveforms.
            if name.starts_with("al_sbr_ps") || name.starts_with("al_sbr_esbr") {
                skipped.push(name.to_owned());
                return false;
            }
            true
        })
        .collect();
    let streams = probe(&files);
    let results = in_parallel(&streams, |stream| {
        let name = stem(&stream.file).to_owned();
        let config =
            AudioSpecificConfig::parse(&stream.extradata).unwrap_or_else(|e| panic!("{name}: {e}"));
        let decoded = decode_stream(stream, &config, &name);
        assert_eq!(
            (decoded.sbr, decoded.ps),
            (decoded.packets, 0),
            "{name}: packets of SBR and of PS"
        );
        let (mut output, mut channels, sample_rate) =
            (decoded.output, decoded.channels, decoded.sample_rate);
        if channels == 2 && config.channels() == 1 {
            // The decoder gives a single channel element with SBR as two
            // channels, the mono signal in both where it carries no
            // parametric stereo (ISO/IEC 14496-3, clause 1.6.6.3).
            let pairs = output.chunks_exact(2);
            assert!(
                pairs.clone().all(|p| p[0] == p[1]),
                "{name}: channels differ"
            );
            (output, channels) = (pairs.map(|p| p[0]).collect(), 1);
        }
        let reference = match name.strip_prefix("al_sbr_gen_") {
            // The variants of a program_config_element() share the
            // references of their channel configuration.
            Some(_) => reference(&annex, &name.replace("TopPCE", "Top"), &config),
            None => reference_in(
                &annex.join("referencesWav/add-opt"),
                &name.replacen("al_sbr_", "al_sbr_hq_", 1),
                &config,
            ),
        };
        let expected = sbr_name(&name);
        assert_eq!(
            (reference.channels, reference.sample_rate),
            (channels, sample_rate),
            "{name}"
        );
        assert_eq!(sample_rate, expected.output, "{name}");
        // The references start with the output.
        assert_eq!(output.len(), reference.samples.len(), "{name}");
        let (max, rms) = sbr_difference(&output, &reference);
        let tool = name.split('_').nth(2).unwrap();
        let (max_limit, rms_limit) = sbr_limits(tool);
        let pass = max <= max_limit && rms <= rms_limit;
        (name, format!("maxDiff {max:.3}, RMS {rms:.4}"), pass)
    });
    let mut results = results;
    results.sort();
    let mut failed = Vec::new();
    for (name, report, pass) in &results {
        eprintln!("{name}: {report}");
        if !pass {
            failed.push(name);
        }
    }
    skipped.sort();
    eprintln!(
        "skipped, of parametric stereo, tested apart, or enhanced SBR: {} sequences: {skipped:?}",
        skipped.len()
    );
    eprintln!("passed: {} sequences", results.len() - failed.len());
    assert!(failed.is_empty(), "failed: {failed:?}");
    assert_eq!(results.len(), 69);
}

/// The limits of Table 93 on the largest difference and the RMS of the
/// difference from the reference, in units of 16-bit PCM samples, of the
/// unrestricted decoding of parametric stereo of sequence `number`; those
/// with none are held to the tightest, of 00.
fn ps_limits(number: u32) -> (f64, f64) {
    match number {
        1 => (12.0, 1.8),
        2 => (30.0, 3.6),
        _ => (8.0, 1.7),
    }
}

/// The MP4 sequences of parametric stereo (`al_sbr_ps_<nn>_new`, and the
/// signalling variants of 03, Table 93) decode to the reference waveforms
/// of the unrestricted parametric stereo tool (`al_sbr_ps_<nn>_ur`), within
/// the limits of Table 93, or within those of 00, the tightest, where it
/// gives none. Those without the suffix `_new`, "non-conformant and
/// therefore deprecated" (clause 7.18.2.4), are skipped and listed.
//
// As of SBR, the reference waveforms stand in for the reference decoder of
// clause 7.18.2.3.
#[test]
fn ps_sequences_decode_to_their_reference_waveforms() {
    let annex = annex();
    let mut skipped = Vec::new();
    let files: Vec<PathBuf> = files(&annex.join("compressedMp4"), "mp4")
        .into_iter()
        .filter(|f| {
            let name = stem(f);
            if !name.starts_with("al_sbr_ps") {
                return false;
            }
            if !name.ends_with("_new") && !name.contains("_sig") {
                skipped.push(name.to_owned());
                return false;
            }
            true
        })
        .collect();
    let streams = probe(&files);
    let results = in_parallel(&streams, |stream| {
        let name = stem(&stream.file).to_owned();
        let config =
            AudioSpecificConfig::parse(&stream.extradata).unwrap_or_else(|e| panic!("{name}: {e}"));
        let decoded = decode_stream(stream, &config, &name);
        assert_eq!(decoded.sbr, decoded.packets, "{name}: packets of SBR");
        assert!(decoded.ps > 0, "{name}: no packet of PS");
        let (output, channels, sample_rate) =
            (decoded.output, decoded.channels, decoded.sample_rate);
        let number: u32 = name["al_sbr_ps_".len()..][..2].parse().unwrap();
        let reference = reference_in(
            &annex.join("referencesWav/add-opt"),
            &format!("al_sbr_ps_{number:02}_ur"),
            &config,
        );
        assert_eq!(
            (reference.channels, reference.sample_rate),
            (channels, sample_rate),
            "{name}"
        );
        assert_eq!(output.len(), reference.samples.len(), "{name}");
        let (max, rms) = sbr_difference(&output, &reference);
        let (max_limit, rms_limit) = ps_limits(number);
        let pass = max <= max_limit && rms <= rms_limit;
        (name, format!("maxDiff {max:.3}, RMS {rms:.4}"), pass)
    });
    let mut results = results;
    results.sort();
    let mut failed = Vec::new();
    for (name, report, pass) in &results {
        eprintln!("{name}: {report}");
        if !pass {
            failed.push(name);
        }
    }
    skipped.sort();
    eprintln!(
        "skipped, deprecated: {} sequences: {skipped:?}",
        skipped.len()
    );
    eprintln!("passed: {} sequences", results.len() - failed.len());
    assert!(failed.is_empty(), "failed: {failed:?}");
    assert_eq!(results.len(), 9);
}
