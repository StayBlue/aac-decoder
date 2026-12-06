// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads a `raw_data_block()` from any data, its first byte choosing the
//! configuration it is read with: the sampling frequency whose tables it
//! takes, whether it is of MPEG-4 audio, and whether a CRC protects it.

#![no_main]

use aac_decoder::internals::{Config, RawDataBlock, SamplingFrequency};
use libfuzzer_sys::fuzz_target;

const FREQUENCIES: [u32; 12] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
];

fuzz_target!(|data: &[u8]| {
    let Some((&choice, block)) = data.split_first() else {
        return;
    };
    let config = Config {
        frequency: SamplingFrequency::for_rate(FREQUENCIES[usize::from(choice & 0xF) % 12]),
        mpeg4: choice & 0x10 != 0,
    };
    let crc = (choice & 0x20 != 0).then_some(0xFFFF);
    if let Ok(read) = RawDataBlock::read(block, config, crc) {
        assert!(read.len <= block.len());
        assert_eq!(read.crc.is_some(), crc.is_some());
        for payload in &read.sbr {
            assert!(payload.bits.end <= 8 * read.len);
        }
    }
});
