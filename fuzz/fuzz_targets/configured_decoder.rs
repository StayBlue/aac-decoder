// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Decodes `raw_data_block()`s from any data, with any configuration: its
//! first byte, if below 0x80, is the length of the `AudioSpecificConfig()`
//! that follows it, and from 0x80 up says that the next three bytes,
//! big-endian, are the sampling frequency in Hz of a stream without a
//! configuration, and the fourth its channel configuration. The rest are
//! blocks, each after two bytes of its length, big-endian.
//!
//! Unlike `decoder`, it reaches the signalling of SBR and PS, program
//! configurations, and sampling frequencies without an index. As there,
//! after a block that gives an error, the next block must decode as it
//! does with the decoder from before that block.

#![no_main]

use aac_decoder::{AudioSpecificConfig, BLOCK_SAMPLES, Decoder};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&choice, rest)) = data.split_first() else {
        return;
    };
    let (decoder, mut rest) = match choice {
        0x80.. => {
            let Some((&[a, b, c, configuration], rest)) = rest.split_first_chunk::<4>() else {
                return;
            };
            let rate = u32::from_be_bytes([0, a, b, c]);
            (Decoder::from_raw(rate, configuration), rest)
        }
        len => {
            let Some((config, rest)) = rest.split_at_checked(usize::from(len)) else {
                return;
            };
            let decoder = AudioSpecificConfig::parse(config).map(|config| Decoder::new(&config));
            (decoder, rest)
        }
    };
    let Ok(mut decoder) = decoder else {
        return;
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
            assert!(
                samples.is_empty() || [BLOCK_SAMPLES, 2 * BLOCK_SAMPLES].contains(&samples.len())
            );
            assert_eq!(
                samples.interleaved().len(),
                samples.channels() * samples.len()
            );
            assert!(samples.sample_rate() > 0);
            assert!(samples.interleaved().iter().all(|x| x.is_finite()));
        }
    }
});
