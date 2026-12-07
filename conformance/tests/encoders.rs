// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads streams that encoders, run as separate programs, make of a test
//! signal: ffmpeg's native AAC encoder for AAC LC, and `fdkaac` for HE-AAC
//! and HE-AAC v2, with CRCs. Decodes those it can, and compares the samples
//! with those that ffmpeg's decoder and FAAD2's, run as separate programs,
//! give. All of them must be on the path, and a missing one fails the test;
//! see the crate's documentation. `EVIDENCE.md` gives the versions used.

use std::path::{Path, PathBuf};
use std::process::Command;

use aac_decoder::adts::{Frame, RawDataBlocks};
use aac_decoder::internals::{Codebook, Element, MsMask, WindowSequence, adts_blocks};
use aac_decoder::{Decoder, Speaker};
use aac_decoder_symphonia::AacDecoder;
use symphonia_core::audio::{Channels, GenericAudioBufferRef, Position};
use symphonia_core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia_core::codecs::audio::well_known::profiles::CODEC_PROFILE_AAC_HE;
use symphonia_core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia_core::packet::PacketRef;
use symphonia_core::units::{Duration, Timestamp};

const RATE: u32 = 44_100;

/// A directory of its own for a test's files, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aac-decoder-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Six seconds of stereo at 44.1 kHz as 16-bit WAV: tones that differ
/// between the channels, noise, and clicks, for the encoders to use M/S,
/// intensity stereo, noise substitution, TNS and short windows.
fn test_signal(path: &Path) {
    write_signal(path, 2);
}

/// The test signal of [`test_signal`], of its first `channels` channels.
fn write_signal(path: &Path, channels: u16) {
    let samples = 6 * RATE as usize;
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut noise = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    };
    let mut pcm = Vec::with_capacity(4 * samples);
    for t in 0..samples {
        let s = t as f64 / f64::from(RATE);
        let tone = |hz: f64| (std::f64::consts::TAU * hz * s).sin();
        let n = noise();
        let click = if t % 11_025 < 32 {
            0.8 * noise().signum()
        } else {
            0.0
        };
        let left = 0.3 * tone(440.0) + 0.2 * tone(5_000.0) + 0.15 * n + click;
        let right = 0.3 * tone(440.0) + 0.1 * tone(7_000.0) + 0.12 * n + 0.05 * noise();
        for x in [left, right].into_iter().take(usize::from(channels)) {
            let x = (x.clamp(-1.0, 1.0) * 32_000.0) as i16;
            pcm.extend(x.to_le_bytes());
        }
    }
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + pcm.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes()); // PCM
    wav.extend(channels.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((2 * u32::from(channels) * RATE).to_le_bytes()); // bytes per second
    wav.extend((2 * channels).to_le_bytes()); // bytes per frame
    wav.extend(16u16.to_le_bytes()); // bits per sample
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    std::fs::write(path, wav).unwrap();
}

fn run(command: &mut Command) {
    let output = (command.output()).unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(output.status.success(), "{command:?}: {output:?}");
}

/// What a stream's blocks held.
#[derive(Default)]
struct Seen {
    frames: usize,
    protected: usize,
    pairs: usize,
    sbr: usize,
    noise: bool,
    intensity: bool,
}

/// Reads every frame of the ADTS stream at `path`, and every block of each.
fn read(path: &Path) -> Seen {
    let data = std::fs::read(path).unwrap();
    let mut rest = data.as_slice();
    let mut seen = Seen::default();
    while !rest.is_empty() {
        let frame = Frame::parse(rest).unwrap();
        let blocks = adts_blocks(&frame)
            .unwrap_or_else(|e| panic!("{}, frame {}: {e}", path.display(), seen.frames));
        if let RawDataBlocks::Single {
            crc_check: Some(_), ..
        } = frame.raw_data_blocks()
        {
            seen.protected += 1;
        }
        for block in &blocks {
            seen.sbr += block.sbr.len();
            for element in &block.elements {
                if let Element::Pair(pair) = element {
                    seen.pairs += 1;
                    for channel in &pair.channels {
                        let bands = channel.band_types.iter().flatten();
                        for &band_type in bands {
                            seen.noise |= band_type == Codebook::NOISE;
                            seen.intensity |= band_type.is_intensity();
                        }
                    }
                }
            }
        }
        rest = &rest[frame.header().frame_length()..];
        seen.frames += 1;
    }
    seen
}

/// ffmpeg's native encoder, whose AAC LC uses noise substitution and
/// intensity stereo at low rates.
#[test]
fn ffmpeg_streams_are_read() {
    let dir = TempDir::new("ffmpeg");
    let wav = dir.0.join("signal.wav");
    test_signal(&wav);
    for bitrate in ["40k", "128k"] {
        let aac = dir.0.join(format!("{bitrate}.aac"));
        run(Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(&wav)
            .args(["-c:a", "aac", "-b:a", bitrate, "-f", "adts"])
            .arg(&aac));
        let seen = read(&aac);
        assert!(seen.frames > 250 && seen.pairs == seen.frames, "{bitrate}");
        if bitrate == "40k" {
            assert!(seen.noise && seen.intensity);
        }
    }
}

/// `fdkaac`'s HE-AAC and HE-AAC v2, whose frames a CRC protects: of a
/// pair and its SBR, and of one channel with SBR and PS.
#[test]
fn fdkaac_streams_with_crcs_are_read() {
    let dir = TempDir::new("fdkaac");
    let wav = dir.0.join("signal.wav");
    test_signal(&wav);
    for (profile, bitrate, pairs) in [("5", "64", true), ("29", "32", false)] {
        let aac = dir.0.join(format!("{profile}.aac"));
        run(Command::new("fdkaac")
            .args(["-S", "-C", "-f", "2", "-p", profile, "-b", bitrate, "-o"])
            .arg(&aac)
            .arg(&wav));
        let seen = read(&aac);
        assert!(seen.frames > 100, "{profile}");
        assert_eq!(seen.protected, seen.frames, "{profile}");
        assert_eq!(seen.sbr, seen.frames, "{profile}");
        assert_eq!(seen.pairs == seen.frames, pairs, "{profile}");
    }
}

/// The standard output of `command`, which must succeed.
fn output(command: &mut Command) -> Vec<u8> {
    let output = (command.output()).unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(output.status.success(), "{command:?}: {output:?}");
    output.stdout
}

/// 32-bit float samples, little-endian.
fn floats(bytes: &[u8]) -> Vec<f32> {
    (bytes.chunks_exact(4))
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

/// How many of a stream's channels' window sequences used each tool.
#[derive(Debug, Default)]
struct Tools {
    short: usize,
    tns: usize,
    ms: usize,
    intensity: usize,
}

/// Decodes the ADTS stream at `path` with this decoder: its samples,
/// interleaved, and the tools its window sequences used.
fn decode(path: &Path) -> (Vec<f32>, Tools) {
    let data = std::fs::read(path).unwrap();
    let mut rest = data.as_slice();
    let mut decoder = None;
    let (mut samples, mut tools) = (Vec::new(), Tools::default());
    while !rest.is_empty() {
        let frame = Frame::parse(rest).unwrap();
        for block in adts_blocks(&frame).unwrap() {
            for element in &block.elements {
                let channels = match element {
                    Element::Single { channel, .. } => std::slice::from_ref(&**channel),
                    Element::Pair(pair) => {
                        tools.ms += usize::from(pair.ms_mask != MsMask::None);
                        &pair.channels[..]
                    }
                    _ => &[],
                };
                for channel in channels {
                    let info = &channel.info;
                    tools.short += usize::from(info.window_sequence == WindowSequence::EightShort);
                    tools.tns += usize::from(channel.tns.is_some());
                    let mut bands = channel.band_types.iter().flatten();
                    tools.intensity += usize::from(bands.any(|b| b.is_intensity()));
                }
            }
        }
        let decoder = decoder.get_or_insert_with(|| Decoder::from_adts(frame.header()));
        samples.extend_from_slice(decoder.decode_adts(&frame).unwrap().interleaved());
        rest = &rest[frame.header().frame_length()..];
    }
    (samples, tools)
}

/// Whether `samples` are within `2^-(k-1) / sqrt(12)` RMS of `reference`,
/// and within `2^-(k-2)` of it everywhere, for an accuracy of `k` bits: the
/// measurement of ISO/IEC 14496-26 (clause 7.1.2.2.1), which asks 16 bits
/// of conformance.
fn agrees(samples: &[f32], reference: &[f32], k: i32) -> Result<(), String> {
    if samples.len() != reference.len() {
        return Err(format!(
            "{} samples against {}",
            samples.len(),
            reference.len()
        ));
    }
    let (mut sum, mut max) = (0.0, 0.0f64);
    for (&x, &y) in samples.iter().zip(reference) {
        let d = f64::from(x) - f64::from(y);
        sum += d * d;
        max = max.max(d.abs());
    }
    let rms = (sum / samples.len() as f64).sqrt();
    match rms < 2f64.powi(-(k - 1)) / 12f64.sqrt() && max <= 2f64.powi(-(k - 2)) {
        true => Ok(()),
        false => Err(format!("RMS {rms:e}, largest {max:e}")),
    }
}

/// ffmpeg's AAC LC of one channel and two, with short windows, TNS, M/S
/// and intensity stereo, but without noise substitution, whose noise no
/// two decoders make alike, decodes to the samples that ffmpeg's decoder
/// and FAAD2's give, from the first, within 20 bits.
#[test]
fn ffmpeg_streams_decode_as_ffmpeg_and_faad_decode_them() {
    let dir = TempDir::new("lc");
    for channels in [1, 2] {
        let wav = dir.0.join(format!("signal-{channels}.wav"));
        write_signal(&wav, channels);
        for bitrate in ["32k", "128k"] {
            let name = format!("{channels} channels, {bitrate}");
            let aac = dir.0.join(format!("{channels}-{bitrate}.aac"));
            run(Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-i"])
                .arg(&wav)
                .args(["-c:a", "aac", "-b:a", bitrate, "-aac_pns", "0"])
                .args(["-f", "adts"])
                .arg(&aac));
            let (samples, tools) = decode(&aac);
            assert!(tools.short > 0 && tools.tns > 0, "{name}: {tools:?}");
            let stereo = tools.ms > 0 && tools.intensity > 0;
            assert!(channels == 1 || stereo, "{name}: {tools:?}");
            let ffmpeg = floats(&output(
                Command::new("ffmpeg")
                    .args(["-v", "error", "-i"])
                    .arg(&aac)
                    .args(["-f", "f32le", "-"]),
            ));
            let faad = floats(&output(
                Command::new("faad")
                    .args(["-q", "-w", "-f", "2", "-b", "4"])
                    .arg(&aac),
            ));
            for (decoder, reference) in [("ffmpeg", ffmpeg), ("FAAD2", faad)] {
                if let Err(why) = agrees(&samples, &reference, 20) {
                    panic!("{name}, against {decoder}: {why}; {tools:?}");
                }
            }
        }
    }
}

/// The bytes of `digits`, binary digits with spaces between them as they
/// read best, padded with zeros to a whole byte.
fn bytes(digits: &str) -> Vec<u8> {
    let bits: Vec<u8> = digits
        .bytes()
        .filter(|b| *b != b' ')
        .map(|b| b - b'0')
        .collect();
    (bits.chunks(8))
        .map(|byte| (0..8).fold(0, |a, i| (a << 1) | byte.get(i).copied().unwrap_or(0)))
        .collect()
}

/// An ADTS frame of MPEG-4 AAC LC in mono at 48 kHz, without CRCs, of a
/// block of one `single_channel_element()` of the
/// `individual_channel_stream()` `ics`.
fn adts_frame(ics: &str) -> Vec<u8> {
    let block = bytes(&format!("000 0000 {ics} 111"));
    let header = format!(
        "111111111111 0 00 1 01 0011 0 001 0 0 0 0 {:013b} 11111111111 00",
        7 + block.len()
    );
    [bytes(&header), block].concat()
}

/// The first block's samples, which overlap no window sequence before
/// them, decode as ffmpeg's decoder and FAAD2's decode them: of a stream
/// whose first window sequence is loud, and whose second is silent.
#[test]
fn the_first_block_decodes_as_ffmpeg_and_faad_decode_it() {
    let dir = TempDir::new("first");
    let aac = dir.0.join("first.aac");
    // Global gain 180, a long sine window of one band of codebook 6 and
    // scalefactor 180, whose lines are 4, 4, 4, -4; then a silent one.
    let loud = "10110100 0 00 0 000001 0 0110 00001 0 0 0 0 11111111100 11111111111";
    let silent = "01100100 0 00 0 000000 0 0 0 0";
    std::fs::write(&aac, [adts_frame(loud), adts_frame(silent)].concat()).unwrap();
    let (samples, _) = decode(&aac);
    assert_eq!(samples.len(), 2048);
    assert!(samples[..1024].iter().any(|x| x.abs() > 0.1));
    let ffmpeg = floats(&output(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&aac)
            .args(["-f", "f32le", "-"]),
    ));
    let faad = floats(&output(
        Command::new("faad")
            .args(["-q", "-w", "-f", "2", "-b", "4"])
            .arg(&aac),
    ));
    for (name, reference) in [("ffmpeg", ffmpeg), ("FAAD2", faad)] {
        if let Err(why) = agrees(&samples, &reference, 20) {
            panic!("against {name}: {why}");
        }
    }
}

/// `fdkaac`'s HE-AAC of one channel and two, and its HE-AAC v2, decode to
/// the samples that ffmpeg's decoder gives, from the first, within the 16
/// bits that ISO/IEC 14496-26 asks of conformance: the single channel
/// element as two channels, of its mono signal where it carries no
/// parametric stereo. Every frame is of SBR, and those of HE-AAC v2 of
/// parametric stereo, after the first.
#[test]
fn fdkaac_he_streams_decode_as_ffmpeg_decodes_them() {
    // FAAD2 is not a reference here: it gives other samples than this
    // decoder and ffmpeg's in some frames with variable borders, where the
    // conformance sequences' reference waveforms agree with this decoder.
    let dir = TempDir::new("he");
    for (channels, profile, bitrate) in [(1, "5", "32"), (2, "5", "48"), (2, "29", "32")] {
        let name = format!("profile {profile}, {channels} channels, {bitrate} kbit/s");
        let wav = dir.0.join(format!("signal-{channels}.wav"));
        write_signal(&wav, channels);
        let aac = dir.0.join(format!("{profile}-{channels}.aac"));
        run(Command::new("fdkaac")
            .args(["-S", "-f", "2", "-p", profile, "-b", bitrate, "-o"])
            .arg(&aac)
            .arg(&wav));
        let (samples, _) = decode(&aac);
        // A single channel element with SBR gives two channels, as a pair
        // does.
        let data = std::fs::read(&aac).unwrap();
        let first = Frame::parse(&data).unwrap();
        let mut decoder = Decoder::from_adts(first.header());
        let speakers = decoder.decode_adts(&first).unwrap().speakers();
        assert_eq!(
            speakers,
            Some(&[Speaker::FrontLeft, Speaker::FrontRight][..]),
            "{name}"
        );
        let (mut rest, mut frames) = (&data[first.header().frame_length()..], 1);
        while !rest.is_empty() {
            let frame = Frame::parse(rest).unwrap();
            let samples = decoder.decode_adts(&frame).unwrap();
            assert!(samples.sbr(), "{name}, frame {frames}");
            assert_eq!(samples.ps(), profile == "29", "{name}, frame {frames}");
            rest = &rest[frame.header().frame_length()..];
            frames += 1;
        }
        let ffmpeg = floats(&output(
            Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&aac)
                .args(["-f", "f32le", "-"]),
        ));
        if let Err(why) = agrees(&samples, &ffmpeg, 16) {
            panic!("{name}: {why}");
        }
    }
}

/// The samples that ffmpeg's decoder and FAAD2's give of the ADTS stream at
/// `path`, by name.
fn oracles(path: &Path) -> [(&'static str, Vec<f32>); 2] {
    let ffmpeg = floats(&output(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-f", "f32le", "-"]),
    ));
    let faad = floats(&output(
        Command::new("faad")
            .args(["-q", "-w", "-f", "2", "-b", "4"])
            .arg(path),
    ));
    [("ffmpeg", ffmpeg), ("FAAD2", faad)]
}

/// The ADTS stream `data` of one block a frame and no CRCs, with each frame
/// changed by `change`, which is given its header's 7 bytes and its block.
fn changed(data: &[u8], change: impl Fn(&mut Vec<u8>, &mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let length = Frame::parse(rest).unwrap().header().frame_length();
        let (mut header, mut block) = (rest[..7].to_vec(), rest[7..length].to_vec());
        assert_eq!(header[1] & 1, 1, "without CRCs");
        change(&mut header, &mut block);
        out.extend(header);
        out.extend(block);
        rest = &rest[length..];
    }
    out
}

/// Encodes the stereo test signal with ffmpeg's encoder at `bitrate`, with
/// noise substitution where `pns`, into `dir`.
fn ffmpeg_stream(dir: &Path, bitrate: &str, pns: bool) -> PathBuf {
    let wav = dir.join("signal.wav");
    test_signal(&wav);
    let aac = dir.join("stream.aac");
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-c:a", "aac", "-b:a", bitrate])
        .args(["-aac_pns", if pns { "1" } else { "0" }])
        .args(["-f", "adts"])
        .arg(&aac));
    aac
}

/// Bytes after the block of each ADTS frame, which `aac_frame_length`
/// counts, are ignored by ffmpeg's decoder and FAAD2's: they give the
/// samples that they give without them, as this decoder does.
#[test]
fn ffmpeg_and_faad_ignore_bytes_after_a_block() {
    let dir = TempDir::new("after");
    let aac = ffmpeg_stream(&dir.0, "128k", false);
    let longer = dir.0.join("longer.aac");
    let data = changed(&std::fs::read(&aac).unwrap(), |header, block| {
        block.extend([0, 0]);
        let length = 7 + block.len();
        header[3] = header[3] & 0xfc | (length >> 11) as u8;
        header[4] = (length >> 3) as u8;
        header[5] = header[5] & 0x1f | (length << 5) as u8;
    });
    std::fs::write(&longer, data).unwrap();
    assert_eq!(decode(&longer).0, decode(&aac).0);
    for ((name, reference), (_, samples)) in oracles(&aac).into_iter().zip(oracles(&longer)) {
        assert!(samples == reference, "{name}");
    }
}

/// ffmpeg's decoder and FAAD2's decode noise substitution in ADTS frames
/// marked as of MPEG-2 AAC (`ID` 1), whose ISO/IEC 13818-7 reserves its
/// codebook: they give the samples that they give of the frames marked as
/// of MPEG-4 audio, as this decoder does.
#[test]
fn ffmpeg_and_faad_decode_noise_in_mpeg2_streams() {
    let dir = TempDir::new("mpeg2");
    let aac = ffmpeg_stream(&dir.0, "32k", true);
    assert!(read(&aac).noise, "the stream substitutes noise");
    let mpeg2 = dir.0.join("mpeg2.aac");
    let data = changed(&std::fs::read(&aac).unwrap(), |header, _| {
        assert_eq!(header[1] & 0x08, 0, "of MPEG-4 audio");
        header[1] |= 0x08;
    });
    std::fs::write(&mpeg2, data).unwrap();
    assert_eq!(decode(&mpeg2).0, decode(&aac).0);
    for ((name, reference), (_, samples)) in oracles(&aac).into_iter().zip(oracles(&mpeg2)) {
        assert!(samples == reference, "{name}");
    }
}

/// The samples of `buffer`, interleaved.
fn interleave(buffer: &GenericAudioBufferRef<'_>) -> Vec<f32> {
    let mut samples = vec![0.0; buffer.frames() * buffer.num_planes()];
    buffer.copy_to_slice_interleaved(&mut samples);
    samples
}

/// HE-AAC of one channel, through the Symphonia adapter: as
/// `raw_data_block()`s with an `AudioSpecificConfig` that leaves SBR to
/// the stream, and as ADTS frames. Both give this decoder's samples, at
/// twice the sampling frequency of the configuration from the first
/// packet, and of the High Efficiency profile.
#[test]
fn the_symphonia_adapter_decodes_he_aac_as_the_decoder_does() {
    let dir = TempDir::new("symphonia");
    let wav = dir.0.join("signal.wav");
    write_signal(&wav, 1);
    let aac = dir.0.join("he.aac");
    run(Command::new("fdkaac")
        .args(["-S", "-f", "2", "-p", "5", "-b", "32", "-o"])
        .arg(&aac)
        .arg(&wav));
    let (expected, _) = decode(&aac);
    let data = std::fs::read(&aac).unwrap();
    let mut frames = Vec::new();
    let mut rest = data.as_slice();
    while !rest.is_empty() {
        let length = Frame::parse(rest).unwrap().header().frame_length();
        frames.push(&rest[..length]);
        rest = &rest[length..];
    }
    let header = *Frame::parse(frames[0]).unwrap().header();
    let rates = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    let index = rates
        .iter()
        .position(|&r| r == header.sample_rate())
        .unwrap();
    // AAC LC, the sampling frequency index, the channel configuration, and
    // a GASpecificConfig() of three zeros.
    let config =
        (2u16 << 11) | ((index as u16) << 7) | (u16::from(header.channel_configuration()) << 3);
    let mut with_config = AudioCodecParameters::new();
    with_config
        .for_codec(CODEC_ID_AAC)
        .with_extra_data(Box::new(config.to_be_bytes()));
    let mut adts = AudioCodecParameters::new();
    adts.for_codec(CODEC_ID_AAC);
    for params in [with_config, adts] {
        let mut decoder = AacDecoder::try_new(&params, &AudioDecoderOptions::default()).unwrap();
        let mut samples = Vec::new();
        for frame in &frames {
            let data = match params.extra_data {
                Some(_) => match Frame::parse(frame).unwrap().raw_data_blocks() {
                    RawDataBlocks::Single { block, .. } => *block,
                    blocks => panic!("{blocks:?}"),
                },
                None => frame,
            };
            let packet = PacketRef::new(0, Timestamp::new(0), Duration::new(2048), data);
            let buffer = decoder.decode_ref(&packet).unwrap();
            samples.extend(interleave(&buffer));
            assert_eq!(buffer.spec().rate(), 2 * header.sample_rate());
            let stereo = Position::FRONT_LEFT | Position::FRONT_RIGHT;
            assert_eq!(buffer.spec().channels(), &Channels::Positioned(stereo));
        }
        assert_eq!(
            decoder.codec_params().sample_rate,
            Some(2 * header.sample_rate())
        );
        // Of SBR, without parametric stereo.
        assert_eq!(decoder.codec_params().profile, Some(CODEC_PROFILE_AAC_HE));
        assert_eq!(
            samples,
            expected,
            "extra data: {}",
            params.extra_data.is_some()
        );
    }
}

/// The bits of WAVE_FORMAT_EXTENSIBLE's `dwChannelMask`, in the order of
/// the channels of a WAV file, as ffmpeg names them.
const WAV_SPEAKERS: [&str; 11] = [
    "FL", "FR", "FC", "LFE", "BL", "BR", "FLC", "FRC", "BC", "SL", "SR",
];

/// One second of 16-bit WAV at 48 kHz of the speakers of `mask` (see
/// [`WAV_SPEAKERS`]), each a tone of its own: 60 Hz of the low frequency
/// speaker, which an LFE element carries, and others far apart.
fn write_tones(path: &Path, mask: u32) {
    let rate = 48_000u32;
    let bits: Vec<u32> = (0..32).filter(|bit| (mask >> bit) & 1 == 1).collect();
    let channels = bits.len() as u16;
    let mut pcm = Vec::new();
    for t in 0..rate {
        let s = f64::from(t) / f64::from(rate);
        for (i, &bit) in bits.iter().enumerate() {
            let hz = if bit == 3 {
                60.0
            } else {
                300.0 + 470.0 * i as f64
            };
            let x = (0.3 * (std::f64::consts::TAU * hz * s).sin() * 32_000.0) as i16;
            pcm.extend(x.to_le_bytes());
        }
    }
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((60 + pcm.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(40u32.to_le_bytes());
    wav.extend(0xFFFEu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
    wav.extend(channels.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((2 * u32::from(channels) * rate).to_le_bytes());
    wav.extend((2 * channels).to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(22u16.to_le_bytes()); // cbSize
    wav.extend(16u16.to_le_bytes()); // wValidBitsPerSample
    wav.extend(mask.to_le_bytes());
    // KSDATAFORMAT_SUBTYPE_PCM
    wav.extend([
        0x01, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71,
    ]);
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    std::fs::write(path, wav).unwrap();
}

/// The speaker of each channel of a 32-bit float WAV file, by the bits of
/// its channel mask, and its samples, interleaved.
fn read_wav(data: &[u8]) -> (Vec<u32>, Vec<f32>) {
    let mut rest = &data[12..];
    let (mut speakers, mut samples) = (None, None);
    while rest.len() >= 8 {
        // Of a WAV file written to a pipe, the data's size is not known,
        // and the data runs to the end.
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        let size = size.min(rest.len() - 8);
        let body = &rest[8..8 + size];
        match &rest[..4] {
            b"fmt " => {
                let channels = u16::from_le_bytes([body[2], body[3]]);
                let mask = match u16::from_le_bytes([body[0], body[1]]) {
                    0xFFFE => u32::from_le_bytes(body[20..24].try_into().unwrap()),
                    _ if channels == 1 => 1 << 2,
                    _ if channels == 2 => 0b11,
                    tag => panic!("a format {tag:#x} of {channels} channels"),
                };
                speakers = Some((0..32).filter(|bit| (mask >> bit) & 1 == 1).collect());
            }
            b"data" => samples = Some(floats(body)),
            _ => {}
        }
        rest = &rest[(8 + size).next_multiple_of(2).min(rest.len())..];
    }
    (speakers.unwrap(), samples.unwrap())
}

/// The channel of `channels`, interleaved in `samples`, whose samples are
/// most like those of `reference`, and how alike: their correlation.
fn likest(reference: &[f32], samples: &[f32], channels: usize) -> (usize, f64) {
    let correlation = |c: usize| {
        let other = samples.iter().skip(c).step_by(channels);
        let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
        for (&x, &y) in reference.iter().zip(other) {
            let (x, y) = (f64::from(x), f64::from(y));
            (xy, xx, yy) = (xy + x * y, xx + x * x, yy + y * y);
        }
        xy / (xx * yy).sqrt()
    };
    (0..channels)
        .map(|c| (c, correlation(c)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

/// ffmpeg's decoder, run as a separate program, places the channels of
/// `program_config_element()`s where this decoder names their speakers:
/// of streams that ffmpeg's encoder writes with `-aac_pce`, and of its 5.1
/// with the back pair moved to the side channels, which it does not write.
/// Its WAV speakers are taken as the decoder's are in Symphonia: the
/// surround speakers at the back, or at the sides beside rear surround
/// speakers.
#[test]
fn ffmpeg_places_the_channels_of_programs_as_this_decoder_does() {
    use Speaker::*;
    let dir = TempDir::new("programs");
    let named = |speaker: Speaker, speakers: &[Speaker]| match speaker {
        FrontLeft => "FL",
        FrontRight => "FR",
        FrontCenter => "FC",
        LowFrequency => "LFE",
        FrontLeftCenter => "FLC",
        FrontRightCenter => "FRC",
        RearCenter => "BC",
        SurroundLeft if speakers.contains(&RearSurroundLeft) => "SL",
        SurroundRight if speakers.contains(&RearSurroundRight) => "SR",
        SurroundLeft | RearSurroundLeft => "BL",
        SurroundRight | RearSurroundRight => "BR",
        SideSurroundLeft => "SL",
        SideSurroundRight => "SR",
        other => panic!("{other:?}"),
    };
    // Stereo, 2.1, quad, 5.1, 6.1, 7.1 and 7.1 (wide), by their masks.
    let layouts = [
        (0x003, false),
        (0x00B, false),
        (0x033, false),
        (0x03F, false),
        (0x03F, true),
        (0x70F, false),
        (0x63F, false),
        (0x0FF, false),
    ];
    for (mask, side) in layouts {
        let wav = dir.0.join("tones.wav");
        write_tones(&wav, mask);
        let aac = dir.0.join("program.aac");
        run(Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(&wav)
            .args(["-c:a", "aac", "-b:a", "256k", "-aac_pce", "1", "-f", "adts"])
            .arg(&aac));
        if side {
            // num_side_channel_elements 1 and num_back_channel_elements 0,
            // of the program that starts the first block, and any after:
            // its elements stay as they were, and the back pair is a side
            // pair.
            let data = std::fs::read(&aac).unwrap();
            assert_eq!(data[7] >> 5, 0b101, "a first block that starts with ID_PCE");
            let data = changed(&data, |_, block| {
                if block[0] >> 5 != 0b101 {
                    return;
                }
                // Bits 17 to 24 of the block: num_side_channel_elements and
                // num_back_channel_elements.
                let bits = u32::from_be_bytes(block[..4].try_into().unwrap());
                let counts = (bits >> 7) & 0xFF;
                assert_eq!(counts, 0x01, "no side elements and one back element");
                let bits = (bits & !(0xFF << 7)) | (0x10 << 7);
                block[..4].copy_from_slice(&bits.to_be_bytes());
            });
            std::fs::write(&aac, data).unwrap();
        }
        let data = std::fs::read(&aac).unwrap();
        let frame = Frame::parse(&data).unwrap();
        let mut decoder = Decoder::from_adts(frame.header());
        let speakers = decoder
            .decode_adts(&frame)
            .unwrap()
            .speakers()
            .unwrap()
            .to_vec();
        let (samples, _) = decode(&aac);
        let (positions, reference) = read_wav(&output(
            Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&aac)
                .args(["-c:a", "pcm_f32le", "-f", "wav", "-"]),
        ));
        assert_eq!(positions.len(), speakers.len(), "{mask:#x}");
        let channels = speakers.len();
        for (c, &speaker) in speakers.iter().enumerate() {
            let ours: Vec<f32> = samples.iter().skip(c).step_by(channels).copied().collect();
            let (theirs, correlation) = likest(&ours, &reference, channels);
            assert!(correlation > 0.999, "{mask:#x} {speaker:?}: {correlation}");
            let position = WAV_SPEAKERS[positions[theirs] as usize];
            assert_eq!(
                named(speaker, &speakers),
                position,
                "{mask:#x} {side} {speaker:?}"
            );
        }
    }
}
