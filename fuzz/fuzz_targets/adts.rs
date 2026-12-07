// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads ADTS frames and their `raw_data_block()`s from any data, and
//! decodes them, resynchronizing after each error as a stream does.

#![no_main]

use aac_decoder::adts::{self, Frame, RawDataBlocks};
use aac_decoder::internals::adts_blocks;
use aac_decoder::{BLOCK_SAMPLES, Decoder};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut rest = data;
    let mut decoder: Option<Decoder> = None;
    while !rest.is_empty() {
        match Frame::parse(rest) {
            Ok(frame) => {
                let len = frame.header().frame_length();
                let blocks = match frame.raw_data_blocks() {
                    RawDataBlocks::Single { block, .. } => block.len(),
                    RawDataBlocks::Delimited(blocks) => blocks.iter().map(|(b, _)| b.len()).sum(),
                    RawDataBlocks::Contiguous { data, .. } => data.len(),
                };
                assert!(blocks < len);
                if let Ok(read) = adts_blocks(&frame) {
                    assert!(read.iter().map(|block| block.len).sum::<usize>() <= blocks);
                }
                let decoder = decoder.get_or_insert_with(|| Decoder::from_adts(frame.header()));
                if let Ok(samples) = decoder.decode_adts(&frame) {
                    let blocks = frame.header().raw_data_blocks();
                    // Twice as many with SBR.
                    assert!(samples.len() <= blocks * 2 * BLOCK_SAMPLES);
                    assert_eq!(
                        samples.interleaved().len(),
                        samples.channels() * samples.len()
                    );
                    assert!(samples.interleaved().iter().all(|x| x.is_finite()));
                }
                rest = &rest[len..];
            }
            Err(_) => match adts::resync(rest) {
                Some(offset) => rest = &rest[offset..],
                None => break,
            },
        }
    }
});
