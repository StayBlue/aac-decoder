// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads streams that encoders, run as separate programs, make of a test
//! signal: ffmpeg's native AAC encoder for AAC LC, and `fdkaac` for HE-AAC
//! and HE-AAC v2, with CRCs. Both must be on the path; run
//! `cargo test -- --ignored`. `EVIDENCE.md` gives the versions used.

use std::path::{Path, PathBuf};
use std::process::Command;

use aac_decoder::adts::{Frame, RawDataBlocks};
use aac_decoder::internals::{Codebook, Element, adts_blocks};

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
        for x in [left, right] {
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
    wav.extend(2u16.to_le_bytes()); // channels
    wav.extend(RATE.to_le_bytes());
    wav.extend((4 * RATE).to_le_bytes()); // bytes per second
    wav.extend(4u16.to_le_bytes()); // bytes per frame
    wav.extend(16u16.to_le_bytes()); // bits per sample
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    std::fs::write(path, wav).unwrap();
}

fn run(command: &mut Command) {
    let output = command.output().expect("the encoder runs");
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
#[ignore = "needs ffmpeg"]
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
#[ignore = "needs fdkaac"]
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
