// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! The channel configurations that a header or an `AudioSpecificConfig()`
//! gives by number.

/// An audio channel element that gives channels of the output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A `single_channel_element()`.
    Single,
    /// A `channel_pair_element()`.
    Pair,
    /// An `lfe_channel_element()`.
    Lfe,
}

impl Kind {
    /// The channels of the element.
    pub fn channels(self) -> usize {
        match self {
            Self::Pair => 2,
            Self::Single | Self::Lfe => 1,
        }
    }
}

/// The audio channel elements of channel configuration `value`, in the
/// order received, if it has a default mapping: 1 to 7 (Table 42), and the
/// 11 to 14 that ISO/IEC 14496-3 adds (Table 1.23). 0 has none, as a
/// `program_config_element()` gives its channels, and the others are
/// reserved.
pub fn elements(value: u32) -> Option<&'static [Kind]> {
    use Kind::{Lfe, Pair, Single};
    let elements: &[Kind] = match value {
        1 => &[Single],
        2 => &[Pair],
        3 => &[Single, Pair],
        4 => &[Single, Pair, Single],
        5 => &[Single, Pair, Pair],
        6 => &[Single, Pair, Pair, Lfe],
        7 => &[Single, Pair, Pair, Pair, Lfe],
        11 => &[Single, Pair, Pair, Single, Lfe],
        12 => &[Single, Pair, Pair, Pair, Lfe],
        13 => &[
            Single, Pair, Pair, Pair, Pair, Single, Lfe, Lfe, Single, Pair, Pair, Single, Pair,
            Single, Single, Pair,
        ],
        14 => &[Single, Pair, Pair, Lfe, Pair],
        _ => return None,
    };
    Some(elements)
}

/// The channels of channel configuration `value`, the low frequency
/// enhancement channels among them, if it has a default mapping (see
/// [`elements`]).
pub fn channels(value: u32) -> Option<usize> {
    elements(value).map(|elements| elements.iter().map(|e| e.channels()).sum())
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
