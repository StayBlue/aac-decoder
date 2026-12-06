// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! The sampling frequencies coded by their index.

/// The sampling frequencies in Hz by `sampling_frequency_index` (Table 35),
/// with the 7350 Hz that ISO/IEC 14496-3 adds at 0xc (Table 1.22).
const FREQUENCIES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// The sampling frequency of an MPEG-2 `sampling_frequency_index` (Table
/// 35), which reserves the indexes from 0xc up.
pub fn mpeg2(index: u32) -> Option<u32> {
    FREQUENCIES[..12].get(index as usize).copied()
}

/// The sampling frequency of an MPEG-4 `samplingFrequencyIndex` (ISO/IEC
/// 14496-3, Table 1.22), which reserves 0xd and 0xe; the escape value 0xf
/// has none.
pub fn mpeg4(index: u32) -> Option<u32> {
    FREQUENCIES.get(index as usize).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_follow_table_35_and_table_1_22() {
        let table = [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000,
        ];
        for (index, hz) in table.into_iter().enumerate() {
            assert_eq!(mpeg2(index as u32), Some(hz));
            assert_eq!(mpeg4(index as u32), Some(hz));
        }
        assert_eq!(mpeg2(0xc), None);
        assert_eq!(mpeg4(0xc), Some(7_350));
        for index in 0xd..=0xf {
            assert_eq!(mpeg2(index), None);
            assert_eq!(mpeg4(index), None);
        }
    }
}
