// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads ADTS frames and their `raw_data_block()`s from any data, and
//! decodes them, resynchronizing after each error as a stream does.
//!
//! The CRCs of a protected frame whose `adts_buffer_fullness` is odd, as
//! that of a stream of variable rate is, are rewritten to match before it
//! is read, so that the blocks they protect are decoded; those of others
//! are left to fail.

#![no_main]

use aac_decoder::adts::{self, Frame, Header, RawDataBlocks};
use aac_decoder::internals::{Config, RawDataBlock, SamplingFrequency, adts_blocks, crc16};
use aac_decoder::{BLOCK_SAMPLES, Decoder};
use libfuzzer_sys::fuzz_target;

/// The bytes of `adts_fixed_header()` and `adts_variable_header()`.
const HEADER_LEN: usize = 7;

fuzz_target!(|data: &[u8]| {
    let mut data = data.to_vec();
    let mut at = 0;
    let mut decoder: Option<Decoder> = None;
    while at < data.len() {
        fix_crcs(&mut data[at..]);
        let rest = &data[at..];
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
                at += len;
            }
            Err(_) => match adts::resync(rest) {
                Some(offset) => at += offset,
                None => break,
            },
        }
    }
});

/// Rewrites the CRCs of the protected frame at the start of `data`, if its
/// `adts_buffer_fullness` is odd, to those of what they protect, where its
/// blocks can be read.
fn fix_crcs(data: &mut [u8]) {
    let Ok(header) = Header::parse(data) else {
        return;
    };
    if !header.protected() || header.buffer_fullness() & 1 == 0 {
        return;
    }
    let Some(frame) = data.get_mut(..header.frame_length()) else {
        return;
    };
    let blocks = header.raw_data_blocks();
    // The header, a raw_data_block_position for each block but the first,
    // and the crc_check of adts_error_check() or adts_header_error_check().
    let header_len = HEADER_LEN + 2 * blocks;
    if blocks > 1 {
        let crc = crc16(frame[..header_len - 2].iter().copied());
        frame[header_len - 2..header_len].copy_from_slice(&crc.to_be_bytes());
    }
    let Ok(parsed) = Frame::parse(frame) else {
        return;
    };
    let config = Config {
        frequency: SamplingFrequency::for_rate(header.sample_rate()),
    };
    // Where each crc_check is, and what it should be.
    let mut crcs = Vec::new();
    match parsed.raw_data_blocks() {
        RawDataBlocks::Single { block, .. } => {
            let register = crc16(frame[..HEADER_LEN].iter().copied());
            if let Ok(Some(crc)) = RawDataBlock::read(block, config, Some(register)).map(|r| r.crc)
            {
                crcs.push((HEADER_LEN, crc));
            }
        }
        RawDataBlocks::Delimited(delimited) => {
            for (block, _) in delimited.iter() {
                // Each block's crc_check follows it.
                let end = block.as_ptr() as usize - frame.as_ptr() as usize + block.len();
                if let Ok(Some(crc)) =
                    RawDataBlock::read(block, config, Some(0xFFFF)).map(|r| r.crc)
                {
                    crcs.push((end, crc));
                }
            }
        }
        RawDataBlocks::Contiguous { .. } => {}
    }
    for (at, crc) in crcs {
        frame[at..at + 2].copy_from_slice(&crc.to_be_bytes());
    }
}
