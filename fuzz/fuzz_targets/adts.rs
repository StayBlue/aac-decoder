// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads ADTS frames and their `raw_data_block()`s from any data,
//! resynchronizing after each error as a stream does.

#![no_main]

use aac_decoder::adts::{self, Frame, RawDataBlocks};
use aac_decoder::internals::adts_blocks;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut rest = data;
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
                rest = &rest[len..];
            }
            Err(_) => match adts::resync(rest) {
                Some(offset) => rest = &rest[offset..],
                None => break,
            },
        }
    }
});
