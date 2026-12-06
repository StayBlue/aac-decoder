// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! A decoder of MPEG-2 and MPEG-4 AAC in the Low Complexity profile, alone,
//! with spectral band replication (SBR, "HE-AAC"), or with SBR and
//! parametric stereo (PS, "HE-AAC v2"), implemented from ISO/IEC 13818-7
//! and ISO/IEC 14496-3.
//!
//! Clause and table references refer to ISO/IEC 13818-7:2006, or, where
//! they name it, to ISO/IEC 14496-3:2019.
//!
//! It reads streams in two forms:
//!
//! - frames of the Audio Data Transport Stream (ADTS), each of which
//!   describes the stream in its header: see [`adts`];
//! - `raw_data_block()`s, as a container carries them, with the
//!   [`AudioSpecificConfig`] that the container gives beside them.
//!
//! The data is untrusted: on any input, it returns what it holds or an
//! [`Error`], and never panics.

pub mod adts;
mod audio_specific_config;
mod bitstream;
mod channel_configuration;
mod crc;
mod error;
// The parts that only `internals` reads until a decoder reads them.
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
mod huffman;
mod program_config;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
mod raw_data_block;
mod sampling_frequency;
#[cfg_attr(not(feature = "unstable"), allow(dead_code))]
mod scalefactor_bands;

pub use audio_specific_config::{AudioSpecificConfig, Ps, Sbr};
pub use error::{Error, Invalid, Unsupported};
pub use program_config::{ChannelElement, ProgramConfig};

/// The decoder's parts, for its tests and fuzz targets. Not part of the
/// stable API.
#[cfg(feature = "unstable")]
#[doc(hidden)]
pub mod internals {
    pub use crate::raw_data_block::ics::{
        ChannelStream, Codebook, IcsInfo, Tns, TnsFilter, TnsWindow, WindowSequence, WindowShape,
    };
    pub use crate::raw_data_block::{
        ChannelPair, Config, CouplingChannel, CouplingTarget, Element, GainList, MsMask,
        RawDataBlock, SbrPayload, adts_blocks,
    };
    pub use crate::sampling_frequency::SamplingFrequency;
}
