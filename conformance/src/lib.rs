// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Checks of aac-decoder that need what the repository does not hold: the
//! test sequences and reference waveforms of ISO/IEC 14496-26, and
//! encoders and decoders run as separate programs, as black boxes. They are
//! left out of a plain `cargo test`, and a missing sequence or program is a
//! test failure, not a skip.
//!
//! - `tests/conformance.rs` decodes the test sequences of ISO/IEC 14496-26
//!   to its reference waveforms. Set `AAC_CONFORMANCE_DIR` to the directory
//!   of its electronic annex that holds `compressedAdts`, `compressedMp4`
//!   and `referencesWav`; `ffprobe` must be on the path.
//! - `tests/encoders.rs` decodes streams of ffmpeg's encoder and `fdkaac`,
//!   and compares the samples with those of ffmpeg's decoder and FAAD2's
//!   (`faad`); all of them must be on the path. It also decodes a stream of
//!   `fdkaac` through aac-decoder-symphonia.
//!
//! Run both with `cargo test --release -p aac-decoder-conformance`, or one
//! with `--test conformance` or `--test encoders`. `EVIDENCE.md` gives the
//! versions of the programs that the evidence and references were taken
//! with.
