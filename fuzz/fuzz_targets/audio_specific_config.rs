// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Reads an `AudioSpecificConfig()` from any data.

#![no_main]

use aac_decoder::AudioSpecificConfig;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(config) = AudioSpecificConfig::parse(data) {
        assert!(config.sample_rate() > 0);
        let _ = config.channels();
    }
});
