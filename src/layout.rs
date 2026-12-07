// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Where the channels of a `raw_data_block()`'s audio channel elements go
//! in the output (clause 8.5.3).

use crate::Error;
use crate::ProgramConfig;
use crate::channel_configuration::{self, Kind, Speaker};
use crate::raw_data_block::{Element, RawDataBlock};

/// The audio channel elements of each `raw_data_block()` of a stream, in
/// the order their channels take in the output.
//
// Spec gap: the standards map elements to speakers (clause 8.5.3, and
// ISO/IEC 14496-3, Table 1.23), and do not order the channels of a
// decoder's output. They are given in the order in which the configuration
// lists their elements, as its speakers are: those of a channel
// configuration in the order received, those of a program_config_element()
// front, side and back, then low frequency enhancement, each list in its
// order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layout {
    /// The elements of a channel configuration that has a default mapping,
    /// in the order received (clause 8.5.3.1).
    Configuration(u8),
    /// Elements of these kinds, in the order received: those of the
    /// implicit channel mapping (clause 8.5.3.3).
    Order(Vec<Kind>),
    /// The elements of a `program_config_element()` by their kind and
    /// `element_instance_tag` (clause 8.5.3.2): front, side and back, then
    /// low frequency enhancement.
    Program(Vec<(Kind, u8)>),
}

/// The audio channel elements of a [`Layout`].
enum Elements<'a> {
    /// Of these kinds, in the order received.
    Kinds(&'a [Kind]),
    /// Of these kinds and `element_instance_tag`s.
    Tagged(&'a [(Kind, u8)]),
}

/// The kind of `element`, if it gives channels of the output.
fn kind(element: &Element) -> Option<Kind> {
    match element {
        Element::Single { .. } => Some(Kind::Single),
        Element::Pair(_) => Some(Kind::Pair),
        Element::Lfe { .. } => Some(Kind::Lfe),
        Element::Coupling(_) => None,
    }
}

impl Layout {
    /// The layout of channel configuration `value`, if it has a default
    /// mapping.
    pub fn configuration(value: u32) -> Option<Self> {
        // Spec reading: Table 42 lists the elements "in order received", and
        // does not give their element_instance_tags; any tag is taken.
        channel_configuration::elements(value)?;
        Some(Self::Configuration(u8::try_from(value).ok()?))
    }

    /// The elements, by their kinds in the order received where the layout
    /// gives no tags.
    fn elements(&self) -> Elements<'_> {
        match self {
            Self::Configuration(value) => Elements::Kinds(
                channel_configuration::elements(u32::from(*value)).unwrap_or_default(),
            ),
            Self::Order(kinds) => Elements::Kinds(kinds),
            Self::Program(elements) => Elements::Tagged(elements),
        }
    }

    /// The speaker of each channel, where a channel configuration names
    /// them.
    pub fn speakers(&self) -> Option<&'static [Speaker]> {
        match self {
            Self::Configuration(value) => channel_configuration::speakers(u32::from(*value)),
            Self::Order(_) | Self::Program(_) => None,
        }
    }

    /// The layout that `program_config` gives.
    pub fn program(program_config: &ProgramConfig) -> Self {
        let pair = |e: &crate::ChannelElement| match e.pair {
            true => (Kind::Pair, e.tag),
            false => (Kind::Single, e.tag),
        };
        let speakers = (program_config.front().iter())
            .chain(program_config.side())
            .chain(program_config.back())
            .map(pair);
        let lfe = program_config.lfe().iter().map(|&tag| (Kind::Lfe, tag));
        Self::Program(speakers.chain(lfe).collect())
    }

    /// The implicit layout of `block`, the first of its stream: its
    /// elements in the order received (clause 8.5.3.3).
    pub fn implicit(block: &RawDataBlock<'_>) -> Self {
        // Spec reading: the implicit mapping assigns speakers to the SCEs,
        // then the CPEs or pairs of SCEs, then the SCEs after them, and the
        // LFEs, by their number (clause 8.5.3.3). The channels are kept in
        // the order their elements are received, which is that of their
        // speakers where the SCEs, CPEs and LFEs come in that order.
        Self::Order(block.elements.iter().filter_map(kind).collect())
    }

    /// Whether it is of a single channel element alone.
    pub fn is_single(&self) -> bool {
        match self.elements() {
            Elements::Kinds(kinds) => kinds == [Kind::Single],
            Elements::Tagged(elements) => matches!(elements, [(Kind::Single, _)]),
        }
    }

    /// The channels of the output.
    pub fn channels(&self) -> usize {
        match self.elements() {
            Elements::Kinds(kinds) => kinds.iter().map(|k| k.channels()).sum(),
            Elements::Tagged(elements) => elements.iter().map(|(k, _)| k.channels()).sum(),
        }
    }

    /// The first channel in the output of each of `block`'s elements, in
    /// the block's order: `None` for those that give no channel of the
    /// output.
    ///
    /// Fails where the block's elements are not those of the layout.
    pub fn place(&self, block: &RawDataBlock<'_>) -> Result<Vec<Option<usize>>, Error> {
        let elements = block.elements.iter();
        let mismatch =
            || Error::invalid("a raw_data_block() whose elements differ from the configuration's");
        let mut placed = 0;
        let channels: Vec<Option<usize>> = match self.elements() {
            // Spec reading: "The number of front, side and back channels as
            // specified in the PCE must be present in that block and all
            // subsequent raw_data_block()'s" (clause 8.5.3.2), and the
            // elements of the implicit mapping "may not change within the
            // bitstream without sending a program_config_element()" (clause
            // 8.5.3.3). This is taken for every configuration, a channel
            // configuration's too, and for the low frequency enhancement
            // channels: each block holds the layout's elements, in the
            // layout's order where it gives no tags, and no others.
            Elements::Kinds(kinds) => {
                let mut first = 0;
                elements
                    .map(|element| {
                        let Some(kind) = kind(element) else {
                            return Ok(None);
                        };
                        if kinds.get(placed) != Some(&kind) {
                            return Err(mismatch());
                        }
                        placed += 1;
                        first += kind.channels();
                        Ok(Some(first - kind.channels()))
                    })
                    .collect::<Result<_, _>>()?
            }
            Elements::Tagged(listed) => elements
                .map(|element| {
                    let Some(kind) = kind(element) else {
                        return Ok(None);
                    };
                    let at = (listed.iter())
                        .position(|&listed| listed == (kind, element.tag()))
                        .ok_or_else(mismatch)?;
                    placed += 1;
                    let before = listed[..at].iter().map(|(k, _)| k.channels()).sum();
                    Ok(Some(before))
                })
                .collect::<Result<_, _>>()?,
        };
        // The block's tags are unique within each kind of element, so that
        // no listed element is placed twice.
        let listed = match self.elements() {
            Elements::Kinds(kinds) => kinds.len(),
            Elements::Tagged(elements) => elements.len(),
        };
        if placed != listed {
            return Err(mismatch());
        }
        Ok(channels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program_config::tests::bytes;
    use crate::raw_data_block::Config;
    use crate::sampling_frequency::SamplingFrequency;

    /// A silent long `individual_channel_stream()` of no bands.
    const SILENT: &str = "01100100 0 00 0 000000 0 0 0 0";

    /// A block of `elements`, each by its kind and tag, and `ID_END`.
    fn block(elements: &[(Kind, u8)]) -> RawDataBlock<'static> {
        let mut digits = String::new();
        for &(kind, tag) in elements {
            let id = match kind {
                Kind::Single => "000",
                Kind::Pair => "001",
                Kind::Lfe => "011",
            };
            digits += &format!("{id} {tag:04b} ");
            match kind {
                // common_window 0, and two streams.
                Kind::Pair => digits += &format!("0 {SILENT} {SILENT} "),
                _ => digits += &format!("{SILENT} "),
            }
        }
        digits += "111";
        let config = Config {
            frequency: SamplingFrequency::Hz48000,
        };
        RawDataBlock::read(bytes(&digits).leak(), config, None).unwrap()
    }

    #[test]
    fn a_configuration_places_its_elements_in_order() {
        let layout = Layout::configuration(6).unwrap();
        assert_eq!(layout.channels(), 6);
        use Kind::*;
        let five_one = block(&[(Single, 0), (Pair, 0), (Pair, 1), (Lfe, 0)]);
        assert_eq!(
            layout.place(&five_one).unwrap(),
            [Some(0), Some(1), Some(3), Some(5)]
        );
        // Any tags; but not another order, nor fewer or more elements.
        let tags = block(&[(Single, 3), (Pair, 7), (Pair, 2), (Lfe, 9)]);
        assert!(layout.place(&tags).is_ok());
        for elements in [
            &[(Single, 0), (Pair, 0), (Lfe, 0), (Pair, 1)][..],
            &[(Single, 0), (Pair, 0), (Pair, 1)],
            &[(Single, 0), (Pair, 0), (Pair, 1), (Lfe, 0), (Single, 1)],
        ] {
            assert!(layout.place(&block(elements)).is_err(), "{elements:?}");
        }
    }

    #[test]
    fn a_program_places_its_elements_by_tag() {
        use Kind::*;
        let layout = Layout::Program(vec![(Single, 0), (Single, 15), (Lfe, 2)]);
        assert_eq!(layout.channels(), 3);
        let shuffled = block(&[(Lfe, 2), (Single, 15), (Single, 0)]);
        assert_eq!(
            layout.place(&shuffled).unwrap(),
            [Some(2), Some(1), Some(0)]
        );
        for elements in [
            &[(Single, 0), (Single, 15)][..],
            &[(Single, 0), (Single, 14), (Lfe, 2)],
            &[(Single, 0), (Single, 15), (Lfe, 2), (Single, 1)],
            &[(Single, 0), (Lfe, 15), (Lfe, 2)],
        ] {
            assert!(layout.place(&block(elements)).is_err(), "{elements:?}");
        }
    }

    #[test]
    fn the_implicit_layout_is_that_of_the_first_block() {
        use Kind::*;
        let first = block(&[(Pair, 4), (Single, 1)]);
        let layout = Layout::implicit(&first);
        assert_eq!(layout, Layout::Order(vec![Pair, Single]));
        assert_eq!(layout.place(&first).unwrap(), [Some(0), Some(2)]);
        assert!(layout.place(&block(&[(Single, 1), (Pair, 4)])).is_err());
    }
}
