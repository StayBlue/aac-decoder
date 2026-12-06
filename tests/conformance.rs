// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads the test sequences of ISO/IEC 14496-26:2024, from its electronic
//! annex, which is not distributed with the crate: set
//! `AAC_CONFORMANCE_DIR` to the directory that holds its `compressedAdts`
//! and `compressedMp4`, and run `cargo test -- --ignored`. The
//! `AudioSpecificConfig()` of each MP4 file is taken from the output of
//! `ffprobe -show_streams -show_data`, which must be on the path.
//!
//! Each sequence is held to what its name says of it, by the conventions of
//! clause 6.1 (Tables 2 and 3). The sequences of a tool the decoder does
//! not implement are skipped and listed.

use std::path::{Path, PathBuf};
use std::process::Command;

use aac_decoder::adts::{self, Frame, RawDataBlocks};
use aac_decoder::internals::{Config, RawDataBlock, SamplingFrequency, adts_blocks};
use aac_decoder::{AudioSpecificConfig, Error, Ps, Sbr, Unsupported};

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
#[ignore = "needs the test sequences of ISO/IEC 14496-26"]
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
#[ignore = "needs the test sequences of ISO/IEC 14496-26"]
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
#[ignore = "needs the test sequences of ISO/IEC 14496-26 and ffprobe"]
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
#[ignore = "needs the test sequences of ISO/IEC 14496-26 and ffprobe"]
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
                            mpeg4: true,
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
