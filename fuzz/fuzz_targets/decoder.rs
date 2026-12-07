// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Decodes `raw_data_block()`s from any data: its first byte chooses the
//! `AudioSpecificConfig()` of AAC LC they are decoded with, its sampling
//! frequency and channel configuration, and the rest are blocks, each after
//! two bytes of its length, big-endian.

#![no_main]

use aac_decoder::{AudioSpecificConfig, BLOCK_SAMPLES, Decoder};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&choice, mut rest)) = data.split_first() else {
        return;
    };
    // audioObjectType 2, samplingFrequencyIndex 0 to 11,
    // channelConfiguration 1 to 7, and a GASpecificConfig() of three zeros.
    let index = u16::from(choice & 0xF) % 12;
    let configuration = u16::from(choice >> 4) % 7 + 1;
    let config = (2 << 11) | (index << 7) | (configuration << 3);
    let config = AudioSpecificConfig::parse(&config.to_be_bytes()).unwrap();
    let mut decoder = Decoder::new(&config);
    while let Some((len, after)) = rest.split_first_chunk::<2>() {
        let len = usize::from(u16::from_be_bytes(*len));
        let (block, after) = after.split_at(len.min(after.len()));
        rest = after;
        if let Ok(samples) = decoder.decode(block) {
            assert_eq!(samples.channels(), config.channels());
            assert_eq!(samples.len(), BLOCK_SAMPLES);
            assert!(samples.interleaved().iter().all(|x| x.is_finite()));
        }
    }
});
