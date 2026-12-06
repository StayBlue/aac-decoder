// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! The channel configurations that a header or an `AudioSpecificConfig()`
//! gives by number.

/// The channels of channel configuration `value`, the low frequency
/// enhancement channels among them, if it has a default mapping: 1 to 7
/// (Table 42), and the 11 to 14 that ISO/IEC 14496-3 adds (Table 1.23).
/// 0 has none, as a `program_config_element()` gives its channels, and the
/// others are reserved.
pub fn channels(value: u32) -> Option<usize> {
    match value {
        1..=6 => Some(value as usize),
        // 7.1: 3 front pairs and a centre, and the low frequency
        // enhancement channel.
        7 => Some(8),
        // 6.1.
        11 => Some(7),
        // 7.1 with rear surround speakers; 7.1 with front height speakers.
        12 | 14 => Some(8),
        // 22.2.
        13 => Some(24),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_follow_table_42_and_table_1_23() {
        let table = [
            (0, None),
            (1, Some(1)),
            (2, Some(2)),
            (3, Some(3)),
            (4, Some(4)),
            (5, Some(5)),
            (6, Some(6)),
            (7, Some(8)),
            (8, None),
            (9, None),
            (10, None),
            (11, Some(7)),
            (12, Some(8)),
            (13, Some(24)),
            (14, Some(8)),
            (15, None),
        ];
        for (value, count) in table {
            assert_eq!(channels(value), count, "{value}");
        }
    }
}
