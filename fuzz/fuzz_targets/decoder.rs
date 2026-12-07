// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Decodes `raw_data_block()`s from any data: its first byte chooses the
//! `AudioSpecificConfig()` of AAC LC they are decoded with, its sampling
//! frequency and channel configuration, or channel configuration 0 without
//! a configuration, and the rest are blocks, each after two bytes of its
//! length, big-endian. Neither says whether the stream carries SBR, so the
//! first block decides it.
//!
//! After a block that gives an error, the next block must decode as it
//! does with the decoder from before that block.

#![no_main]

use aac_decoder::{AudioSpecificConfig, BLOCK_SAMPLES, Decoder};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&choice, mut rest)) = data.split_first() else {
        return;
    };
    // audioObjectType 2, samplingFrequencyIndex 0 to 11,
    // channelConfiguration 1 to 7, and a GASpecificConfig() of three zeros;
    // or 0, without a configuration, at its sampling frequency.
    let index = u16::from(choice & 0xF) % 12;
    let configuration = u16::from(choice >> 4) % 8;
    let config = (2 << 11) | (index << 7) | (configuration.max(1) << 3);
    let config = AudioSpecificConfig::parse(&config.to_be_bytes()).unwrap();
    let mut decoder = match configuration {
        0 => Decoder::from_raw(config.sample_rate(), 0).unwrap(),
        _ => Decoder::new(&config),
    };
    // The decoder as it was before the block that gave an error.
    let mut restored: Option<Decoder> = None;
    while let Some((len, after)) = rest.split_first_chunk::<2>() {
        let len = usize::from(u16::from_be_bytes(*len));
        let (block, after) = after.split_at(len.min(after.len()));
        rest = after;
        let before = decoder.clone();
        let result = decoder.decode(block);
        if let Some(mut restored) = restored.take() {
            // After an error, the decoder decodes as if the block that
            // gave it had been left out.
            assert_eq!(restored.decode(block), result);
        }
        if result.is_err() {
            restored = Some(before);
        }
        if let Ok(samples) = result {
            // A single channel with SBR gives two.
            let channels = samples.channels();
            if configuration != 0 {
                assert!(channels == config.channels() || (config.channels(), channels) == (1, 2));
            }
            // SBR doubles the sampling frequency, and the samples, or keeps
            // both.
            let rate = samples.sample_rate();
            assert!(rate == config.sample_rate() || rate == 2 * config.sample_rate());
            let factor = (rate / config.sample_rate()) as usize;
            assert_eq!(samples.len(), factor * BLOCK_SAMPLES);
            assert!(samples.interleaved().iter().all(|x| x.is_finite()));
        }
    }
});
