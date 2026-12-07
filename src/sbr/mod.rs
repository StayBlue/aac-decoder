// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! Spectral band replication (SBR, ISO/IEC 14496-3, 4.6.18), of the high
//! quality SBR tool.

pub mod bitstream;
pub mod envelope;
pub mod frequency;
pub mod hf;
pub mod qmf;
pub mod tables;

use std::ops::Range;

use crate::Error;
use crate::bitstream::BitReader;
use crate::crc::crc10;

use bitstream::{ChannelData, ElementData, Header};
use envelope::{Dequantized, Previous, Scalefactors};
use frequency::BandTables;
use hf::{
    AdjusterState, FRAME_SUBSAMPLES, HIGH_SUBSAMPLES, High, LOW_SUBSAMPLES, Low, RATE, T_HF_ADJ,
    T_HF_GEN,
};
use qmf::{ANALYSIS_BANDS, Analysis, Complex, SYNTHESIS_BANDS, Synthesis};

/// The samples of a channel's frame of core output.
pub const CORE_SAMPLES: usize = FRAME_SUBSAMPLES * ANALYSIS_BANDS;

/// An SBR payload of a `raw_data_block()`: the bits of its
/// `extension_payload()` after the `extension_type`, and whether that is
/// `EXT_SBR_DATA_CRC`.
#[derive(Clone, Copy, Debug)]
pub struct Payload<'a> {
    pub data: &'a [u8],
    pub bits: (usize, usize),
    pub crc: bool,
}

impl Payload<'_> {
    fn range(&self) -> Range<usize> {
        self.bits.0..self.bits.1
    }
}

/// The tables of a header.
#[derive(Clone, Debug)]
struct Tables {
    header: Header,
    bands: BandTables,
    /// The limiter band table of the header's `bs_limiter_bands`.
    limiter: Vec<usize>,
}

/// The SBR decoder of an element: of a single channel element, a channel
/// pair element, an independently switched coupling channel, or of a
/// low frequency enhancement channel, which is only upsampled.
#[derive(Clone, Debug)]
pub struct Element {
    /// `FsSBR`, twice the core's sampling frequency, also where the
    /// output is downsampled to the core's: "the internal sampling rate of
    /// the SBR tool will be 96kHz" for a core of 48 kHz (ISO/IEC 14496-3,
    /// Table 1.11, note a).
    fs_sbr: u32,
    /// The tables of the last header, once one is received.
    tables: Option<Tables>,
    channels: Vec<Channel>,
}

impl Element {
    /// The decoder of an element of `channels` channels at the core's
    /// sampling frequency `fs_core`, whose output is at twice that, or at
    /// that where `downsampled`.
    pub fn new(channels: usize, fs_core: u32, downsampled: bool) -> Self {
        Self {
            fs_sbr: 2 * fs_core,
            tables: None,
            channels: vec![Channel::new(downsampled); channels],
        }
    }

    /// The channels of the element.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Whether what the element keeps for the next frame is within
    /// `limit` of zero.
    pub fn within(&self, limit: f64) -> bool {
        self.channels.iter().all(|channel| channel.within(limit))
    }

    /// Decodes a frame of the element: its channels' core output `input`,
    /// [`CORE_SAMPLES`] samples of each, into `output`, with the SBR
    /// payload sent with it, if one is, of `sbr_data(ID_CPE)` where the
    /// element is a pair and of `sbr_data(ID_SCE)` otherwise.
    pub fn decode(
        &mut self,
        payload: Option<Payload<'_>>,
        input: &[&[f64]],
        output: &mut [&mut [f64]],
    ) -> Result<(), Error> {
        let pair = self.channels.len() == 2;
        let frame = match payload {
            Some(payload) => self.read(payload, pair)?,
            None => None,
        };
        let Some((data, reset)) = frame else {
            for ((channel, input), output) in self.channels.iter_mut().zip(input).zip(output) {
                channel.decode(input, None, output);
            }
            return Ok(());
        };
        let Some(tables) = &self.tables else {
            unreachable!("a frame is read with the tables of a header");
        };
        let bands = &tables.bands;
        let values: Vec<Dequantized> = if data.coupling {
            let [first, second] = &mut self.channels[..] else {
                unreachable!("only a pair is coupled");
            };
            let levels = Scalefactors::decode(&data.channels[0], bands, &first.previous, 1);
            let balances = Scalefactors::decode(&data.channels[1], bands, &second.previous, 2);
            first.previous = levels.last(&data.channels[0]);
            second.previous = balances.last(&data.channels[1]);
            Dequantized::coupled(&levels, &balances, &data.channels[0]).to_vec()
        } else {
            let mut values = Vec::with_capacity(self.channels.len());
            for (channel, data_channel) in self.channels.iter_mut().zip(&data.channels) {
                let decoded = Scalefactors::decode(data_channel, bands, &channel.previous, 1);
                channel.previous = decoded.last(data_channel);
                values.push(Dequantized::single(&decoded, data_channel));
            }
            values
        };
        let channels = self.channels.iter_mut().zip(&data.channels).zip(&values);
        for (((channel, data), values), (input, output)) in channels.zip(input.iter().zip(output)) {
            let frame = Frame {
                data,
                values,
                tables,
                reset,
            };
            channel.decode(input, Some(frame), output);
        }
        Ok(())
    }

    /// Reads `sbr_extension_data()` from `payload`, and returns its
    /// `sbr_data()`, and whether its header resets the decoder; or none
    /// where no header has been received to read it with.
    fn read(
        &mut self,
        payload: Payload<'_>,
        pair: bool,
    ) -> Result<Option<(ElementData, bool)>, Error> {
        let mut r = BitReader::bits(payload.data, payload.range());
        if payload.crc {
            let sent = r.read(10)? as u16;
            // Spec gap: the standard does not say which bits
            // bs_sbr_crc_bits protects. It is taken to protect the rest of
            // the payload, from bs_header_flag to the last of its
            // bs_fill_bits: the CRCs of ISO/IEC 14496-26's al_sbr_e_32 and
            // al_sbr_i_32 sequences match so, and not over the bits up to
            // the end of sbr_data() where fill bits follow it; the test is
            // `sbr_sequences_decode_to_their_reference_waveforms`.
            let start = r.position();
            let protected =
                (start..payload.bits.1).map(|i| payload.data[i / 8] >> (7 - i % 8) & 1 == 1);
            // Spec gap: nor does it say what a decoder does where the CRC
            // does not match. As with those of ADTS, the block is an error.
            if crc10(protected) != sent {
                return Err(Error::invalid("an SBR payload whose CRC does not match"));
            }
        }
        let mut reset = false;
        if r.read_bool()? {
            // bs_header_flag
            let header = Header::read(&mut r)?;
            // "If the reset flag is set to one the decoder ... recalculates
            // the frequency band tables" (4.6.18.3.1): where any of the
            // fields they are made of changes.
            let changed = self
                .tables
                .as_ref()
                .is_none_or(|t| t.header.bands != header.bands);
            if changed {
                let bands = BandTables::new(self.fs_sbr, header.bands).map_err(|_| {
                    Error::invalid(
                        "an SBR header whose frequency band tables break the requirements",
                    )
                })?;
                let limiter = bands.limiter(header.limiter_bands);
                self.tables = Some(Tables {
                    header,
                    bands,
                    limiter,
                });
                reset = true;
            } else if let Some(tables) = &mut self.tables {
                if tables.header.limiter_bands != header.limiter_bands {
                    tables.limiter = tables.bands.limiter(header.limiter_bands);
                }
                tables.header = header;
            }
        }
        let Some(tables) = &self.tables else {
            // Spec gap: an SBR payload before the first header cannot be
            // read. The frame is upsampled, as with no payload.
            return Ok(None);
        };
        let data = ElementData::read(&mut r, &tables.bands, tables.header.amp_res, pair)?;
        Ok(Some((data, reset)))
    }
}

/// The data of a channel's SBR frame.
struct Frame<'a> {
    data: &'a ChannelData,
    values: &'a Dequantized,
    tables: &'a Tables,
    reset: bool,
}

/// The SBR decoder of a channel.
#[derive(Clone, Debug)]
struct Channel {
    analysis: Analysis,
    synthesis: Synthesis,
    /// `W'`, of the last `tHFGen` QMF subsamples of the frame before.
    w: [[Complex; ANALYSIS_BANDS]; T_HF_GEN],
    /// `Y'` of the QMF subsamples of the frame before from `lf` on.
    y: [[Complex; SYNTHESIS_BANDS]; HIGH_SUBSAMPLES - FRAME_SUBSAMPLES],
    /// `kx'`, `M'` and `lTemp`.
    kx: usize,
    m: usize,
    l_temp: usize,
    /// The scalefactors of the last envelope and noise floor.
    previous: Previous,
    /// `bs_invf_mode'` and `bwArray'`.
    invf_mode: [u8; bitstream::MAX_NOISE_BANDS],
    bw: [f64; bitstream::MAX_NOISE_BANDS],
    adjuster: AdjusterState,
}

impl Channel {
    fn new(downsampled: bool) -> Self {
        let bands = if downsampled {
            ANALYSIS_BANDS
        } else {
            SYNTHESIS_BANDS
        };
        Self {
            analysis: Analysis::default(),
            synthesis: Synthesis::new(bands),
            w: [[Complex::ZERO; ANALYSIS_BANDS]; T_HF_GEN],
            y: [[Complex::ZERO; SYNTHESIS_BANDS]; HIGH_SUBSAMPLES - FRAME_SUBSAMPLES],
            // "At start-up lTemp, kx' and bsco' are set to zero" (4.6.18.5).
            kx: 0,
            m: 0,
            l_temp: 0,
            previous: Previous::default(),
            invf_mode: [0; bitstream::MAX_NOISE_BANDS],
            bw: [0.0; bitstream::MAX_NOISE_BANDS],
            adjuster: AdjusterState::default(),
        }
    }

    /// Whether what the channel keeps for the next frame is within `limit`
    /// of zero.
    fn within(&self, limit: f64) -> bool {
        let complex = |x: &Complex| x.re.abs() <= limit && x.im.abs() <= limit;
        let real = |x: &f64| x.abs() <= limit;
        self.analysis.within(limit)
            && self.synthesis.within(limit)
            && self.w.iter().flatten().all(complex)
            && self.y.iter().flatten().all(complex)
            && self.adjuster.g_temp.iter().flatten().all(real)
            && self.adjuster.q_temp.iter().flatten().all(real)
    }

    /// Decodes a frame of the channel, its core output `input` into
    /// `output`, by the SBR `frame` sent for it, or upsampled where none
    /// is.
    fn decode(&mut self, input: &[f64], frame: Option<Frame<'_>>, output: &mut [f64]) {
        let mut w = [[Complex::ZERO; ANALYSIS_BANDS]; FRAME_SUBSAMPLES];
        for (w, input) in w.iter_mut().zip(input.chunks_exact(ANALYSIS_BANDS)) {
            *w = self.analysis.analyze(input);
        }
        // XLow (4.6.18.5): the last tHFGen subsamples of the frame before,
        // then those of this one.
        let (kx_before, kx) = match &frame {
            Some(frame) => (self.kx, frame.tables.bands.kx()),
            // "If the SBR tool is used for pure upsampling without SBR
            // processing", every subband of the low band.
            None => (ANALYSIS_BANDS, ANALYSIS_BANDS),
        };
        let mut x_low: Low = [[Complex::ZERO; ANALYSIS_BANDS]; LOW_SUBSAMPLES];
        for (x, w) in x_low.iter_mut().zip(&self.w) {
            x[..kx_before].copy_from_slice(&w[..kx_before]);
        }
        for (x, w) in x_low[T_HF_GEN..].iter_mut().zip(&w) {
            x[..kx].copy_from_slice(&w[..kx]);
        }
        let mut y: High = [[Complex::ZERO; SYNTHESIS_BANDS]; HIGH_SUBSAMPLES];
        let (m, l_temp) = match &frame {
            Some(frame) => {
                let Frame {
                    data,
                    values,
                    tables,
                    reset,
                } = frame;
                let n_q = tables.bands.n_q();
                let bw = hf::chirp_factors(
                    &data.invf_mode[..n_q],
                    &self.invf_mode[..n_q],
                    &self.bw[..n_q],
                );
                let mut x_high: High = [[Complex::ZERO; SYNTHESIS_BANDS]; HIGH_SUBSAMPLES];
                hf::generate(&x_low, &tables.bands, &data.grid, &bw, &mut x_high);
                hf::adjust(
                    &x_high,
                    data,
                    values,
                    &tables.bands,
                    &tables.limiter,
                    &tables.header,
                    *reset,
                    &mut self.adjuster,
                    &mut y,
                );
                self.bw = bw;
                self.invf_mode = data.invf_mode;
                let grid = &data.grid;
                let end = RATE * grid.t_e[grid.envelopes];
                (tables.bands.m(), end.saturating_sub(FRAME_SUBSAMPLES))
            }
            None => (0, 0),
        };
        // X (4.6.18.5): the low band, and the SBR range of Y' then Y.
        let bands = self.synthesis.bands();
        for (l, output) in output
            .chunks_exact_mut(bands)
            .enumerate()
            .take(FRAME_SUBSAMPLES)
        {
            let mut x = [Complex::ZERO; SYNTHESIS_BANDS];
            let row = &x_low[l + T_HF_ADJ];
            if l < self.l_temp {
                x[..self.kx].copy_from_slice(&row[..self.kx]);
                let range = self.kx..self.kx + self.m;
                x[range.clone()].copy_from_slice(&self.y[l + T_HF_ADJ][range]);
            } else {
                x[..kx].copy_from_slice(&row[..kx]);
                x[kx..kx + m].copy_from_slice(&y[l + T_HF_ADJ][kx..kx + m]);
            }
            self.synthesis.synthesize(&x[..bands], output);
        }
        self.w.copy_from_slice(&w[FRAME_SUBSAMPLES - T_HF_GEN..]);
        self.y.copy_from_slice(&y[FRAME_SUBSAMPLES..]);
        // Spec gap: the standard gives kx', M' and lTemp after a frame of
        // SBR, not after one upsampled. After one, the next frame's XLow
        // takes the whole low band of the frame before, as the upsampled
        // frame did, and X no SBR range of it.
        (self.kx, self.m, self.l_temp) = (kx, m, l_temp);
    }
}
