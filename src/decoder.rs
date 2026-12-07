// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! The decoding of a stream's `raw_data_block()`s into PCM samples.

use crate::adts::{Frame, Header};
use crate::filterbank::Filterbank;
use crate::layout::Layout;
use crate::raw_data_block::ics::{COEFFICIENTS, ChannelStream};
use crate::raw_data_block::{Config, Element, RawDataBlock, adts_blocks};
use crate::sampling_frequency::SamplingFrequency;
use crate::{AudioSpecificConfig, Error, Unsupported, quantization};

/// The samples of a channel's full scale.
//
// Spec reading: the gains are "scaled such that the integer part of the
// output of the IMDCT can be used directly as a 16-bit PCM audio output"
// (clause 8.3.6), whose full scale is 32768, and ISO/IEC 14496-26 measures
// a decoder's output "normalized to be in the range between -1.0 and +1.0"
// (clause 7.1.2.2). The output after the overlap and add is taken as that
// of the IMDCT, and scaled from the one to the other.
const FULL_SCALE: f64 = 32_768.0;

/// The samples of each channel in a `raw_data_block()`.
pub const BLOCK_SAMPLES: usize = COEFFICIENTS;

/// A decoder of one stream of AAC.
///
/// It decodes the stream's `raw_data_block()`s in order, each into
/// [`BLOCK_SAMPLES`] samples of each channel, and keeps from each what the
/// next one overlaps.
///
/// The samples of the first block overlap silence, as no window sequence
/// comes before it. The caller removes the samples that the container says
/// an encoder put before the signal, if it says.
///
/// A stream of MPEG-4 audio in ADTS frames of channel configuration 0 gives
/// no samples until a `program_config_element()` gives its channels; one of
/// MPEG-2 AAC takes the channels of its first `raw_data_block()` until then.
///
/// After an error, the decoder is as it was before the block or frame that
/// gave it: the next one decodes as if that one had been left out of the
/// stream.
#[derive(Clone, Debug)]
pub struct Decoder {
    config: Config,
    sample_rate: u32,
    /// Where the channels of each block's elements go, once the stream's
    /// configuration, or a block, gives it.
    layout: Option<Layout>,
    /// Whether a `program_config_element()` in the stream gives its
    /// channels: in ADTS of channel configuration 0.
    program_configs: bool,
    /// The fields of the ADTS headers that describe the stream.
    adts: Option<AdtsStream>,
    /// The filterbank of each channel of the layout.
    filterbanks: Vec<Filterbank>,
    /// The samples of the last block or frame, interleaved.
    output: Vec<f32>,
}

/// What an ADTS header says of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AdtsStream {
    mpeg4: bool,
    sample_rate: u32,
    channel_configuration: u8,
}

/// Samples that a [`Decoder`] gives, of each of its channels in turn,
/// interleaved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Samples<'a> {
    samples: &'a [f32],
    channels: usize,
    sample_rate: u32,
}

impl<'a> Samples<'a> {
    /// The samples, of each channel in turn, at full scale 1.0. They may
    /// exceed it, where the stream does.
    pub fn interleaved(&self) -> &'a [f32] {
        self.samples
    }

    /// The channels, in the order of the stream's configuration: that of
    /// its channel configuration, or of its `program_config_element()`, the
    /// front channels, the side, the back, and then the low frequency
    /// enhancement channels, as each lists them. Where neither gives them,
    /// they are in the order of the elements of the first
    /// `raw_data_block()`.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The samples of each channel.
    pub fn len(&self) -> usize {
        self.samples.len().checked_div(self.channels).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The sampling frequency, in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

impl Decoder {
    /// A decoder of the `raw_data_block()`s of the stream that `config`
    /// describes, as a container gives them.
    pub fn new(config: &AudioSpecificConfig) -> Self {
        // The program_config_element()s in the stream are left alone: their
        // channel configuration "is evaluated only, if no channel
        // configuration is given outside the AAC payload" (ISO/IEC
        // 14496-3, clause 4.5.1.2).
        let layout = match config.program_config() {
            Some(program_config) => Layout::program(program_config),
            // The configuration is read only with the elements of its
            // channel configuration or with a program_config_element().
            None => Layout::configuration(u32::from(config.channel_configuration()))
                .unwrap_or(Layout::Order(Vec::new())),
        };
        Self::with(
            Config {
                frequency: SamplingFrequency::for_rate(config.sample_rate()),
                mpeg4: true,
            },
            config.sample_rate(),
            Some(layout),
            false,
            None,
        )
    }

    /// A decoder of the stream of ADTS frames whose first frame has the
    /// header `header`.
    pub fn from_adts(header: &Header) -> Self {
        let stream = AdtsStream {
            mpeg4: header.mpeg4(),
            sample_rate: header.sample_rate(),
            channel_configuration: header.channel_configuration(),
        };
        // The 3 bits of channel_configuration give 0 to 7, each of which
        // is either 0, which the stream's program_config_element()s
        // replace, or has its elements.
        let layout = Layout::configuration(u32::from(stream.channel_configuration));
        let program_configs = layout.is_none();
        Self::with(
            Config {
                frequency: SamplingFrequency::for_rate(stream.sample_rate),
                mpeg4: stream.mpeg4,
            },
            stream.sample_rate,
            layout,
            program_configs,
            Some(stream),
        )
    }

    fn with(
        config: Config,
        sample_rate: u32,
        layout: Option<Layout>,
        program_configs: bool,
        adts: Option<AdtsStream>,
    ) -> Self {
        let channels = layout.as_ref().map_or(0, Layout::channels);
        Self {
            config,
            sample_rate,
            layout,
            program_configs,
            adts,
            filterbanks: vec![Filterbank::default(); channels],
            output: Vec::new(),
        }
    }

    /// Decodes the `raw_data_block()` that `data` holds, whole, into
    /// [`BLOCK_SAMPLES`] samples of each channel.
    pub fn decode(&mut self, data: &[u8]) -> Result<Samples<'_>, Error> {
        let block = RawDataBlock::read(data, self.config, None)?;
        if block.len != data.len() {
            return Err(Error::invalid("bytes after a raw_data_block()"));
        }
        self.decode_blocks(&[block])
    }

    /// Decodes the `raw_data_block()`s of the ADTS frame `frame`, in
    /// order, into [`BLOCK_SAMPLES`] samples of each channel for each.
    ///
    /// The CRCs of a protected frame must match. A frame whose header
    /// describes another stream than the frame before, by its MPEG version,
    /// sampling frequency or channel configuration, starts that stream:
    /// the decoder decodes it as a decoder [made](Self::from_adts) from its
    /// header would.
    pub fn decode_adts(&mut self, frame: &Frame<'_>) -> Result<Samples<'_>, Error> {
        let blocks = adts_blocks(frame)?;
        let header = frame.header();
        let stream = AdtsStream {
            mpeg4: header.mpeg4(),
            sample_rate: header.sample_rate(),
            channel_configuration: header.channel_configuration(),
        };
        if self.adts != Some(stream) {
            let mut decoder = Self::from_adts(header);
            decoder.decode_blocks(&blocks)?;
            *self = decoder;
            return Ok(self.samples());
        }
        self.decode_blocks(&blocks)
    }

    /// Decodes `blocks`, in order, or none of them.
    fn decode_blocks(&mut self, blocks: &[RawDataBlock<'_>]) -> Result<Samples<'_>, Error> {
        // Every block is checked, and placed in the output, before any
        // changes the decoder.
        let mut layout = self.layout.clone();
        let mut placements = Vec::with_capacity(blocks.len());
        for block in blocks {
            if self.program_configs {
                // "The configuration indicated by the PCE takes effect at
                // the raw_data_block() containing the PCE" (clause 8.5.3.2),
                // and in MPEG-4 audio "only one program may be configured at
                // a certain time" (ISO/IEC 14496-3, clause 4.5.1.2).
                // Spec gap: neither says which of several in a block, each
                // of a program, configures the decoder. The first is taken.
                if let Some(program_config) = block.program_configs.first() {
                    let program = Layout::program(program_config);
                    if placements.iter().any(Option::is_some) && layout.as_ref() != Some(&program) {
                        // The samples of a frame have one set of channels.
                        return Err(Error::invalid(
                            "a program_config_element() that changes the channels within a frame",
                        ));
                    }
                    layout = Some(program);
                }
            }
            for element in &block.elements {
                match element {
                    Element::Single { channel, .. } | Element::Lfe { channel, .. } => {
                        supported(channel)?;
                    }
                    Element::Pair(_) => return Err(tool("channel_pair_element()")),
                    Element::Coupling(_) => return Err(tool("coupling_channel_element()")),
                }
            }
            if layout.is_none() && !self.config.mpeg4 {
                // Spec reading: before the first program_config_element()
                // of ADTS of channel configuration 0, the implicit channel
                // mapping (clause 8.5.3.3) is taken for MPEG-2 AAC, which
                // MPEG-4 audio does not permit (ISO/IEC 14496-3, clause
                // 4.5.1.2.1.3). Its informative ADTS clause says so: "An
                // MPEG-4 ADTS decoder should not generate any output until
                // it received a program_config_element(), while an MPEG-2
                // ADTS decoder may assume an implicit channel
                // configuration" (clause 1.A.4.3).
                layout = Some(Layout::implicit(block));
            }
            placements.push(match &layout {
                Some(layout) => Some(layout.place(block)?),
                None => None,
            });
        }
        let Some(layout) = layout else {
            self.output.clear();
            return Ok(self.samples());
        };
        let channels = layout.channels();
        if channels == 0 {
            return Err(Error::invalid("a raw_data_block() without channels"));
        }
        if self.layout.as_ref() != Some(&layout) {
            // "At any time when a given PCE ... defines a new (as opposed to
            // repeated) program, the decoder is not obliged to provide
            // audio signal continuity" (clause 8.5.3.2): the channels start
            // anew.
            self.filterbanks = vec![Filterbank::default(); channels];
            self.layout = Some(layout);
        }
        let placed: Vec<_> = (blocks.iter().zip(&placements))
            .filter_map(|(block, placement)| Some((block, placement.as_ref()?)))
            .collect();
        self.output.clear();
        self.output
            .resize(placed.len() * channels * BLOCK_SAMPLES, 0.0);
        let outputs = self.output.chunks_exact_mut(channels * BLOCK_SAMPLES);
        let frequency = self.config.frequency;
        for ((block, placement), output) in placed.into_iter().zip(outputs) {
            for (element, &first) in block.elements.iter().zip(placement) {
                let (Element::Single { channel, .. } | Element::Lfe { channel, .. }) = element
                else {
                    continue;
                };
                // The layout placed the element within its channels.
                let Some(c) = first else { continue };
                let Some(filterbank) = self.filterbanks.get_mut(c) else {
                    continue;
                };
                synthesize(channel, frequency, filterbank, output, c, channels);
            }
        }
        Ok(self.samples())
    }

    fn samples(&self) -> Samples<'_> {
        Samples {
            samples: &self.output,
            channels: self.layout.as_ref().map_or(0, Layout::channels),
            sample_rate: self.sample_rate,
        }
    }
}

/// The error for a tool this version does not decode yet.
fn tool(name: &'static str) -> Error {
    Error::Unsupported(Unsupported::Tool(name))
}

/// Whether the decoder decodes all that `channel` uses.
fn supported(channel: &ChannelStream) -> Result<(), Error> {
    if channel.tns.is_some() {
        return Err(tool("tns_data()"));
    }
    let bands = channel.band_types.iter().flatten();
    if bands.clone().any(|band| band.is_noise()) {
        return Err(tool("perceptual noise substitution"));
    }
    Ok(())
}

/// Decodes `channel` with `filterbank` into channel `c` of `output`, whose
/// samples of `channels` channels are interleaved.
fn synthesize(
    channel: &ChannelStream,
    frequency: SamplingFrequency,
    filterbank: &mut Filterbank,
    output: &mut [f32],
    c: usize,
    channels: usize,
) {
    let mut spec = [0.0; COEFFICIENTS];
    let mut out = [0.0; COEFFICIENTS];
    quantization::reconstruct(channel, frequency, &mut spec);
    let info = &channel.info;
    filterbank.synthesize(&spec, info.window_sequence, info.window_shape, &mut out);
    let samples = output.iter_mut().skip(c).step_by(channels);
    for (output, &sample) in samples.zip(&out) {
        *output = (sample / FULL_SCALE) as f32;
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;
    use crate::program_config::tests::bytes;
    use crate::raw_data_block::ics::tests::book6;

    /// A silent long `individual_channel_stream()` of no bands.
    const SILENT: &str = "01100100 0 00 0 000000 0 0 0 0";

    /// A long sine window, global gain 180, one band of codebook 6 and
    /// scalefactor 180, whose first coefficients are `y` and `z`.
    fn pair(y: i32, z: i32) -> String {
        let ics = "10110100 0 00 0 000001 0 0110 00001 0 0 0 0";
        [ics, &book6(y, z), &book6(0, 0)].concat()
    }

    /// The bytes of a block of `elements`, each the digits of one, and
    /// `ID_END`.
    fn block(elements: &[String]) -> Vec<u8> {
        bytes(&(elements.concat() + "111"))
    }

    fn sce(tag: u8, ics: &str) -> String {
        format!("000 {tag:04b} {ics} ")
    }

    /// A configuration of AAC LC in mono at 48 kHz.
    fn mono() -> AudioSpecificConfig {
        AudioSpecificConfig::parse(&bytes("00010 0011 0001 000")).unwrap()
    }

    /// A line of the first long window, through the IMDCT (clause 15.3.1),
    /// the sine window, and the overlap and add, written from the formulas:
    /// the two blocks of output that its window sequence gives, at full
    /// scale 1.0.
    fn expected(spec: &[(usize, f64)]) -> Vec<f64> {
        let n_len = 2048.0;
        let n0 = (n_len / 2.0 + 1.0) / 2.0;
        (0..2048)
            .map(|n| {
                let x: f64 = (spec.iter())
                    .map(|&(k, s)| {
                        s * (2.0 * PI / n_len * (n as f64 + n0) * (k as f64 + 0.5)).cos()
                    })
                    .sum::<f64>()
                    * 2.0
                    / n_len;
                let w = (PI / n_len * (n as f64 + 0.5)).sin();
                x * w / 32768.0
            })
            .collect()
    }

    #[test]
    fn decodes_lines_into_samples() {
        let mut decoder = Decoder::new(&mono());
        let mut output = Vec::new();
        for elements in [[sce(0, &pair(1, -1))], [sce(0, SILENT)]] {
            let samples = decoder.decode(&block(&elements)).unwrap();
            assert_eq!((samples.channels(), samples.len()), (1, BLOCK_SAMPLES));
            assert_eq!(samples.sample_rate(), 48_000);
            output.extend_from_slice(samples.interleaved());
        }
        // 1 and -1, inverse quantized and scaled by a gain of 2^20.
        let gain = 2f64.powi(20);
        let expected = expected(&[(0, gain), (1, -gain)]);
        for (n, (&x, &y)) in output.iter().zip(&expected).enumerate() {
            assert!((f64::from(x) - y).abs() < 1e-8, "{n}: {x} against {y}");
        }
        assert!(expected.iter().any(|y| y.abs() > 0.01));
    }

    #[test]
    fn an_error_leaves_the_decoder_as_it_was() {
        let first = block(&[sce(0, &pair(3, 2))]);
        let second = block(&[sce(0, &pair(-1, 0))]);
        let mut decoder = Decoder::new(&mono());
        decoder.decode(&first).unwrap();
        let expected = decoder.decode(&second).unwrap().interleaved().to_vec();

        let mut decoder = Decoder::new(&mono());
        decoder.decode(&first).unwrap();
        // Truncated; with bytes after the block; and of two channels.
        assert_eq!(decoder.decode(&first[..3]), Err(Error::Truncated));
        let longer = [first.clone(), vec![0]].concat();
        assert!(decoder.decode(&longer).is_err());
        let two = block(&[sce(0, &pair(1, 1)), sce(1, SILENT)]);
        assert_eq!(
            decoder.decode(&two),
            Err(Error::invalid(
                "a raw_data_block() whose elements differ from the configuration's"
            ))
        );
        assert_eq!(decoder.decode(&second).unwrap().interleaved(), expected);
    }

    #[test]
    fn tools_not_decoded_yet_are_refused() {
        let mut decoder = Decoder::new(&mono());
        // A CPE of two silent streams.
        let pair = block(&[format!("001 0000 0 {SILENT} {SILENT} ")]);
        assert_eq!(
            decoder.decode(&pair),
            Err(Error::Unsupported(Unsupported::Tool(
                "channel_pair_element()"
            )))
        );
        // tns_data_present, with one filter of order 0.
        let tns = "01100100 0 00 0 000000 0 0 1 01 0 000000 00000 0";
        assert_eq!(
            decoder.decode(&block(&[sce(0, tns)])),
            Err(Error::Unsupported(Unsupported::Tool("tns_data()")))
        );
    }

    /// An ADTS frame of AAC LC at 48 kHz, of MPEG-4 audio or MPEG-2 AAC and
    /// of channel configuration `configuration`, of one block, `block`.
    fn frame(mpeg4: bool, configuration: u8, block: &[u8]) -> Vec<u8> {
        let header = format!(
            "111111111111 {} 00 1 01 0011 0 {configuration:03b} 0 0 0 0 {:013b} 11111111111 00",
            u8::from(!mpeg4),
            7 + block.len(),
        );
        [bytes(&header), block.to_vec()].concat()
    }

    #[test]
    fn adts_of_channel_configuration_0_waits_for_a_program_in_mpeg_4() {
        // A program of one front SCE of tag 0, aligned and without a
        // comment.
        let pce = "101 0000 01 0011 0001 0000 0000 00 000 0000 0 0 0 0 0000 000000 00000000 ";
        let without = block(&[sce(0, SILENT)]);
        let with = block(&[pce.to_owned(), sce(0, SILENT)]);
        for mpeg4 in [true, false] {
            let first = frame(mpeg4, 0, &without);
            let first = Frame::parse(&first).unwrap();
            let mut decoder = Decoder::from_adts(first.header());
            let samples = decoder.decode_adts(&first).unwrap();
            match mpeg4 {
                true => assert_eq!((samples.channels(), samples.len()), (0, 0)),
                false => assert_eq!((samples.channels(), samples.len()), (1, BLOCK_SAMPLES)),
            }
            let second = frame(mpeg4, 0, &with);
            let samples = decoder
                .decode_adts(&Frame::parse(&second).unwrap())
                .unwrap();
            assert_eq!((samples.channels(), samples.len()), (1, BLOCK_SAMPLES));
        }
    }

    #[test]
    fn an_adts_header_of_another_stream_starts_it() {
        let mono = frame(true, 1, &block(&[sce(0, &pair(2, 2))]));
        let mono = Frame::parse(&mono).unwrap();
        let mut decoder = Decoder::from_adts(mono.header());
        decoder.decode_adts(&mono).unwrap();
        // The same block, in MPEG-2 AAC: decoded as by a new decoder.
        let mpeg2 = frame(false, 1, &block(&[sce(0, &pair(2, 2))]));
        let mpeg2 = Frame::parse(&mpeg2).unwrap();
        let samples = decoder.decode_adts(&mpeg2).unwrap().interleaved().to_vec();
        let mut fresh = Decoder::from_adts(mpeg2.header());
        assert_eq!(fresh.decode_adts(&mpeg2).unwrap().interleaved(), samples);
    }
}
