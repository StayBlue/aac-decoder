// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! The `program_config_element()` (Table 25), which gives the channels of a
//! program where no channel configuration number does.

use crate::Error;
use crate::bitstream::BitReader;

/// A `program_config_element()`: the audio channel elements of a program,
/// in the groups that place their speakers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramConfig {
    front: Vec<ChannelElement>,
    side: Vec<ChannelElement>,
    back: Vec<ChannelElement>,
    lfe: Vec<u8>,
    comment: Vec<u8>,
}

/// An audio channel element that a [`ProgramConfig`] lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelElement {
    /// Whether it is a `channel_pair_element()` of two channels, rather than
    /// a `single_channel_element()` of one.
    pub pair: bool,
    /// The `element_instance_tag` of the element.
    pub tag: u8,
}

impl ProgramConfig {
    /// Reads a `program_config_element()` from `r`, whose slice starts where
    /// its `byte_alignment()` counts from: the start of the
    /// `raw_data_block()` it is in, or of the `AudioSpecificConfig()` (ISO/IEC
    /// 14496-3, Table 4.2).
    pub(crate) fn read(r: &mut BitReader<'_>) -> Result<Self, Error> {
        r.skip(4)?; // element_instance_tag
        // profile, or object_type in ISO/IEC 14496-3 (Table 4.88): the
        // stream's own object type is what the decoder decodes.
        r.skip(2)?;
        // sampling_frequency_index
        //
        // Spec reading: a nominal frequency, which ISO/IEC 14496-3 lets
        // differ from the stream's (clause 4.5.1.2), and which decoding
        // does not use: the header or the AudioSpecificConfig() gives the
        // frequency the stream is decoded at. It is not checked, so that a
        // reserved or escape value, which no frequency is taken from, does
        // not refuse a stream that can be decoded.
        r.skip(4)?;
        let num_front_channel_elements = r.read(4)?;
        let num_side_channel_elements = r.read(4)?;
        let num_back_channel_elements = r.read(4)?;
        let num_lfe_channel_elements = r.read(2)?;
        let num_assoc_data_elements = r.read(3)?;
        let num_valid_cc_elements = r.read(4)?;
        // The mixdowns, which this decoder does not apply.
        if r.read_bool()? {
            r.skip(4)?; // mono_mixdown_element_number
        }
        if r.read_bool()? {
            r.skip(4)?; // stereo_mixdown_element_number
        }
        if r.read_bool()? {
            r.skip(2 + 1)?; // matrix_mixdown_idx, pseudo_surround_enable
        }
        let front = channel_elements(r, num_front_channel_elements)?;
        let side = channel_elements(r, num_side_channel_elements)?;
        let back = channel_elements(r, num_back_channel_elements)?;
        let lfe = (0..num_lfe_channel_elements)
            .map(|_| Ok(r.read(4)? as u8)) // lfe_element_tag_select
            .collect::<Result<_, Error>>()?;
        // assoc_data_element_tag_select
        r.skip(4 * num_assoc_data_elements as usize)?;
        // cc_element_is_ind_sw, valid_cc_element_tag_select
        r.skip(5 * num_valid_cc_elements as usize)?;
        r.byte_align();
        let comment_field_bytes = r.read(8)?;
        // comment_field_data, as given: the height extension that ISO/IEC
        // 14496-3 carries in it (Table 4.3) is not read.
        let comment = (0..comment_field_bytes)
            .map(|_| Ok(r.read(8)? as u8))
            .collect::<Result<_, Error>>()?;
        Ok(Self {
            front,
            side,
            back,
            lfe,
            comment,
        })
    }

    /// The elements of the front channels, from the front centre outwards.
    pub fn front(&self) -> &[ChannelElement] {
        &self.front
    }

    /// The elements of the side channels, from front to back.
    pub fn side(&self) -> &[ChannelElement] {
        &self.side
    }

    /// The elements of the back channels, from the outside in.
    pub fn back(&self) -> &[ChannelElement] {
        &self.back
    }

    /// The `element_instance_tag`s of the low frequency enhancement channel
    /// elements.
    pub fn lfe(&self) -> &[u8] {
        &self.lfe
    }

    /// The program's channels: those of its front, side and back elements,
    /// and its low frequency enhancement channels.
    pub fn channels(&self) -> usize {
        let elements = self.front.iter().chain(&self.side).chain(&self.back);
        elements.map(|e| if e.pair { 2 } else { 1 }).sum::<usize>() + self.lfe.len()
    }

    /// The bytes of its comment field.
    pub fn comment(&self) -> &[u8] {
        &self.comment
    }
}

/// Reads `count` pairs of an `is_cpe` and a `tag_select`.
fn channel_elements(r: &mut BitReader<'_>, count: u32) -> Result<Vec<ChannelElement>, Error> {
    (0..count)
        .map(|_| {
            Ok(ChannelElement {
                pair: r.read_bool()?,
                tag: r.read(4)? as u8,
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The bytes of a string of binary digits, which may hold spaces, zero
    /// padded to a whole byte.
    pub fn bytes(digits: &str) -> Vec<u8> {
        let bits: Vec<u8> = (digits.bytes())
            .filter(|&c| c != b' ')
            .map(|c| c - b'0')
            .collect();
        (bits.chunks(8))
            .map(|chunk| {
                (0..8).fold(0, |byte, i| {
                    (byte << 1) | chunk.get(i).copied().unwrap_or(0)
                })
            })
            .collect()
    }

    /// 5.1 with a mixdown of each kind, a data stream and a coupling
    /// channel, and a comment.
    const FIVE_ONE: &str = concat!(
        "0101 01 0011", // element_instance_tag, profile, sampling_frequency_index
        "0010 0000 0001 01 001 0001", // front, side, back, lfe, assoc data, cc
        "1 0001",       // mono_mixdown_present, mono_mixdown_element_number
        "1 0010",       // stereo_mixdown_present, stereo_mixdown_element_number
        "1 11 1",       // matrix_mixdown_idx_present, matrix_mixdown_idx, pseudo_surround_enable
        "0 0000 1 0001", // front: an SCE of tag 0, a CPE of tag 1
        "1 0010",       // back: a CPE of tag 2
        "0011",         // lfe_element_tag_select
        "0100",         // assoc_data_element_tag_select
        "1 0101",       // cc_element_is_ind_sw, valid_cc_element_tag_select
        "0000000",      // byte_alignment(): 73 bits so far
        "00000010 01000001 01000010", // comment_field_bytes, "AB"
    );

    #[test]
    fn reads_the_elements_of_each_group() {
        let data = bytes(FIVE_ONE);
        let mut r = BitReader::new(&data);
        let pce = ProgramConfig::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        let element = |pair, tag| ChannelElement { pair, tag };
        assert_eq!(pce.front(), [element(false, 0), element(true, 1)]);
        assert_eq!(pce.side(), []);
        assert_eq!(pce.back(), [element(true, 2)]);
        assert_eq!(pce.lfe(), [3]);
        assert_eq!(pce.channels(), 6);
        assert_eq!(pce.comment(), b"AB");
    }

    /// The alignment counts from the start of the reader's slice.
    #[test]
    fn aligns_from_the_start_of_the_slice() {
        // 3 bits before it, then 39 bits of a PCE of one SCE, aligned at
        // bit 48, where its comment starts.
        let data = bytes(concat!(
            "101",
            "0000 01 0100 0001 0000 0000 00 000 0000 0 0 0",
            "0 0000",
            "111111",
            "00000001 11111111",
        ));
        let mut r = BitReader::new(&data);
        r.skip(3).unwrap();
        let pce = ProgramConfig::read(&mut r).unwrap();
        assert_eq!(pce.channels(), 1);
        assert_eq!(pce.comment(), [0xFF]);
    }

    #[test]
    fn a_short_comment_is_truncated() {
        let data = bytes(FIVE_ONE);
        for len in 0..data.len() {
            assert_eq!(
                ProgramConfig::read(&mut BitReader::new(&data[..len])),
                Err(Error::Truncated),
                "{len}"
            );
        }
    }
}
