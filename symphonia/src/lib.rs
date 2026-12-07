// Copyright (c) 2026 StayBlue
// SPDX-License-Identifier: MIT

//! A decoder of AAC-LC, HE-AAC and HE-AAC v2 for Symphonia, backed by
//! [`aac_decoder`].
//!
//! Register [`AacDecoder`] in a [`CodecRegistry`], ahead of any other
//! decoder of AAC, and make decoders of AAC tracks from it:
//!
//! ```
//! use aac_decoder_symphonia::AacDecoder;
//! use symphonia_core::codecs::registry::CodecRegistry;
//! use symphonia_core::common::Tier;
//!
//! let mut codecs = CodecRegistry::new();
//! codecs.register_audio_decoder_at_tier::<AacDecoder>(Tier::Preferred);
//! ```
//!
//! [`CodecRegistry`]: symphonia_core::codecs::registry::CodecRegistry

use aac_decoder::adts::{Frame, Header};
use aac_decoder::{AudioSpecificConfig, Decoder, Error, Ps, Samples, Sbr, Speaker, Unsupported};
use symphonia_core::audio::sample::SampleFormat;
use symphonia_core::audio::{
    Audio, AudioBuffer, AudioMut, AudioSpec, Channels, GenericAudioBufferRef, Position,
};
use symphonia_core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia_core::codecs::audio::well_known::profiles::{
    CODEC_PROFILE_AAC_HE, CODEC_PROFILE_AAC_HE_V2, CODEC_PROFILE_AAC_LC,
};
use symphonia_core::codecs::audio::{
    AudioCodecParameters, AudioDecoder, AudioDecoderOptions, FinalizeResult,
};
use symphonia_core::codecs::registry::{RegisterableAudioDecoder, SupportedAudioCodec};
use symphonia_core::codecs::{CodecInfo, CodecProfile, CodecProfileInfo};
use symphonia_core::errors::{Error as SymphoniaError, Result};
use symphonia_core::packet::PacketRef;
use symphonia_core::units::Duration;

const CODEC_INFO: CodecInfo = CodecInfo {
    short_name: "aac",
    long_name: "Advanced Audio Coding (aac-decoder)",
    profiles: &[
        CodecProfileInfo {
            profile: CODEC_PROFILE_AAC_LC,
            short_name: "LC",
            long_name: "Low Complexity",
        },
        CodecProfileInfo {
            profile: CODEC_PROFILE_AAC_HE,
            short_name: "HE-AAC",
            long_name: "High Efficiency",
        },
        CodecProfileInfo {
            profile: CODEC_PROFILE_AAC_HE_V2,
            short_name: "HE-AAC v2",
            long_name: "High Efficiency v2",
        },
    ],
};

/// A Symphonia [`AudioDecoder`] of AAC-LC, alone, with SBR (HE-AAC), or
/// with SBR and parametric stereo (HE-AAC v2).
///
/// A track whose codec parameters carry extra data, the
/// `AudioSpecificConfig` that containers such as MP4 and Matroska give,
/// has packets of one `raw_data_block()` each. A track without it has
/// packets of one `raw_data_block()` each, of AAC LC at the sampling
/// frequency of its codec parameters, as a reader of ADTS gives them, or
/// of one ADTS frame each, whose header describes the stream; bytes after
/// the frame are ignored. The raw blocks' channels are those of the
/// channel configuration of as many channels as the track's, 7 for 8.
/// Where the track gives none, or no configuration has as many, a
/// `program_config_element()` in the stream gives them, or until one does,
/// the elements of its first `raw_data_block()`.
///
/// The samples are 32-bit floats at full scale 1.0. Where the decoder names
/// the speakers of the channels, as
/// [`Samples::speakers`](aac_decoder::Samples::speakers) describes, the
/// channels are positioned: [`Channels::Positioned`]. Otherwise, or where
/// two of its speakers would take one of Symphonia's positions, they are
/// discrete: [`Channels::Discrete`], in the order that
/// [`Samples::channels`](aac_decoder::Samples::channels) describes.
///
/// The codec parameters may describe the stream only in part before the
/// first packet is decoded: where a stream signals SBR only in its
/// packets, its first packet doubles the sampling frequency. After each
/// packet, [`AudioDecoder::codec_params`] gives the sampling frequency and
/// the channels of its samples. A stream of ADTS frames may change both
/// where a header describes another stream.
///
/// The profile of the codec parameters is at least that which the
/// `AudioSpecificConfig` says, where the track gives one: High Efficiency
/// where it says that the stream carries SBR, High Efficiency v2 where it
/// says that it carries PS too, and Low Complexity otherwise. It rises to
/// High Efficiency with the first packet decoded with SBR, and to High
/// Efficiency v2 with the first whose two channels parametric stereo
/// gave. It falls back to that of the track only on a reset, or where an
/// ADTS header describes another stream.
///
/// With gapless decoding, the default, a packet's `trim_start` and
/// `trim_end` are removed from the start and the end of its output. They
/// count samples of each channel at the sampling frequency of the track's
/// codec parameters, and are scaled to that of the output, rounded to the
/// nearest sample, where SBR doubles it.
///
/// After an error, the next packet decodes as if the packet that gave it
/// had been left out of the stream.
pub struct AacDecoder {
    params: AudioCodecParameters,
    /// The sampling frequency of the track, before any packet is decoded.
    track_rate: Option<u32>,
    /// The profile of the track and its `AudioSpecificConfig`, before any
    /// packet is decoded.
    profile: Option<CodecProfile>,
    gapless: bool,
    stream: Stream,
    buffer: AudioBuffer<f32>,
}

/// How a track's packets carry its stream.
enum Stream {
    /// As `raw_data_block()`s, which the `AudioSpecificConfig` that made
    /// `initial` describes.
    Config { initial: Decoder, decoder: Decoder },
    /// Without an `AudioSpecificConfig`: as ADTS frames, or as
    /// `raw_data_block()`s of the stream that `raw` decodes, which the
    /// track's sampling frequency and channels make where it gives them;
    /// with the decoder of the last packet decoded.
    Bare {
        raw: Option<Decoder>,
        last: Option<Bare>,
    },
}

/// The decoder of a track's packets without an `AudioSpecificConfig`, by
/// their form.
enum Bare {
    /// ADTS frames, with the stream that the last frame's header describes.
    Adts(AdtsStream, Decoder),
    Raw(Decoder),
}

/// The fields of an ADTS header that describe the stream: its MPEG
/// version, sampling frequency and channel configuration.
type AdtsStream = (bool, u32, u8);

fn adts_stream(header: &Header) -> AdtsStream {
    (
        header.mpeg4(),
        header.sample_rate(),
        header.channel_configuration(),
    )
}

/// Whether `data` starts with the syncword of an ADTS header.
//
// Spec reading: a raw_data_block() whose first 12 bits are 1 starts with
// ID_END (Table 36), and so has no channels to decode: a packet that
// starts with the syncword is an ADTS frame, or no stream.
fn is_adts(data: &[u8]) -> bool {
    matches!(data, [0xFF, second, ..] if second & 0xF0 == 0xF0)
}

/// The `channelConfiguration` of `channels`: that of as many channels,
/// where one has them, or 0.
//
// Spec gap: Symphonia's channels name no channel configuration, and a
// reader may position the speakers of one otherwise than this decoder does.
// The configuration of as many channels (Table 42, and Table 1.23 of
// ISO/IEC 14496-3) is taken, and of 8, the 7 that ADTS too can give,
// rather than 12 or 14.
fn channel_configuration(channels: Option<&Channels>) -> u8 {
    match channels.map_or(0, Channels::count) {
        count @ 1..=6 => count as u8,
        7 => 11,
        8 => 7,
        24 => 13,
        _ => 0,
    }
}

/// The profiles of the decoder, each with the tools of those before it.
const PROFILES: [CodecProfile; 3] = [
    CODEC_PROFILE_AAC_LC,
    CODEC_PROFILE_AAC_HE,
    CODEC_PROFILE_AAC_HE_V2,
];

/// The profile of a stream with SBR where `sbr`, and with parametric
/// stereo where `ps`.
fn profile(sbr: bool, ps: bool) -> CodecProfile {
    match (sbr, ps) {
        (_, true) => CODEC_PROFILE_AAC_HE_V2,
        (true, false) => CODEC_PROFILE_AAC_HE,
        (false, false) => CODEC_PROFILE_AAC_LC,
    }
}

/// Raises `profile` to `to`, where it is below it, or is none of
/// [`PROFILES`].
fn raise(profile: &mut Option<CodecProfile>, to: CodecProfile) {
    let rank = |p: Option<CodecProfile>| p.and_then(|p| PROFILES.iter().position(|&q| q == p));
    if rank(*profile) < rank(Some(to)) {
        *profile = Some(to);
    }
}

impl AacDecoder {
    /// A decoder of the track that `params` describes.
    ///
    /// Fails where the codec is not AAC, where its extra data is not an
    /// `AudioSpecificConfig` of what this decoder decodes, or where it has
    /// none and a sampling frequency of 0, or above 16 777 215 Hz.
    pub fn try_new(params: &AudioCodecParameters, opts: &AudioDecoderOptions) -> Result<Self> {
        if params.codec != CODEC_ID_AAC {
            return Err(SymphoniaError::Unsupported("aac: the codec is not AAC"));
        }
        let mut params = params.clone();
        let track_rate = params.sample_rate;
        let stream = match &params.extra_data {
            Some(extra_data) => {
                let config = AudioSpecificConfig::parse(extra_data).map_err(error)?;
                let sbr = matches!(config.sbr(), Sbr::Present { .. });
                raise(
                    &mut params.profile,
                    profile(sbr, sbr && config.ps() == Ps::Present),
                );
                let initial = Decoder::new(&config);
                Stream::Config {
                    decoder: initial.clone(),
                    initial,
                }
            }
            None => Stream::Bare {
                raw: params
                    .sample_rate
                    .map(|rate| {
                        let configuration = channel_configuration(params.channels.as_ref());
                        Decoder::from_raw(rate, configuration)
                    })
                    .transpose()
                    .map_err(error)?,
                last: None,
            },
        };
        params.sample_format = Some(SampleFormat::F32);
        Ok(Self {
            profile: params.profile,
            params,
            track_rate,
            gapless: opts.gapless,
            stream,
            buffer: AudioBuffer::default(),
        })
    }

    /// Decodes `data`: a `raw_data_block()`, or an ADTS frame where the
    /// track gives no `AudioSpecificConfig`.
    fn decode_data(&mut self, data: &[u8]) -> Result<()> {
        let (buffer, params, profile) = (&mut self.buffer, &mut self.params, self.profile);
        let mut put =
            |samples: Samples<'_>, restarted| present(buffer, params, profile, samples, restarted);
        match &mut self.stream {
            Stream::Config { decoder, .. } => put(decoder.decode(data).map_err(error)?, false),
            Stream::Bare { last, .. } if is_adts(data) => {
                let frame = Frame::parse(data).map_err(error)?;
                let stream = adts_stream(frame.header());
                match last {
                    Some(Bare::Adts(last_stream, decoder)) => {
                        let samples = decoder.decode_adts(&frame).map_err(error)?;
                        let restarted = *last_stream != stream;
                        *last_stream = stream;
                        put(samples, restarted);
                    }
                    _ => {
                        let mut decoder = Decoder::from_adts(frame.header());
                        put(decoder.decode_adts(&frame).map_err(error)?, last.is_some());
                        *last = Some(Bare::Adts(stream, decoder));
                    }
                }
            }
            Stream::Bare { raw, last } => match last {
                Some(Bare::Raw(decoder)) => put(decoder.decode(data).map_err(error)?, false),
                _ => {
                    let Some(raw) = raw else {
                        return Err(SymphoniaError::DecodeError(
                            "aac: a packet without an ADTS header, in a track without a sampling frequency",
                        ));
                    };
                    let mut decoder = raw.clone();
                    put(decoder.decode(data).map_err(error)?, last.is_some());
                    *last = Some(Bare::Raw(decoder));
                }
            },
        }
        Ok(())
    }

    /// The samples of output in `trim`, a number of samples of each channel
    /// at the track's sampling frequency.
    //
    // symphonia-core gives a packet's trims in the track's time base, as
    // its duration: `Packet::block_dur` is their sum. Its readers of ADTS
    // and MP4 were seen to time HE-AAC at the sampling frequency of its AAC
    // LC, which SBR doubles. The codec parameters do not give the time
    // base, which is taken to tick at the track's sampling frequency.
    fn output_samples(&self, trim: Duration) -> u128 {
        let trim = u128::from(trim.get());
        match (self.track_rate, self.params.sample_rate) {
            (Some(track), Some(output)) if track != 0 && track != output => {
                let (track, output) = (u128::from(track), u128::from(output));
                (trim * output + track / 2) / track
            }
            _ => trim,
        }
    }
}

/// Puts `samples` in `buffer`, and describes them in `params`: its profile
/// falls back to `profile`, that of the track, where they `restarted` the
/// stream.
fn present(
    buffer: &mut AudioBuffer<f32>,
    params: &mut AudioCodecParameters,
    profile: Option<CodecProfile>,
    samples: Samples<'_>,
    restarted: bool,
) {
    render(
        buffer,
        samples.interleaved(),
        samples.channels(),
        samples.speakers(),
        samples.sample_rate(),
    );
    params.sample_rate = Some(samples.sample_rate());
    if restarted {
        params.profile = profile;
    }
    if samples.channels() > 0 {
        params.channels = Some(buffer.spec().channels().clone());
        raise(
            &mut params.profile,
            self::profile(samples.sbr(), samples.ps()),
        );
    }
}

impl AudioDecoder for AacDecoder {
    fn reset(&mut self) {
        match &mut self.stream {
            Stream::Config { initial, decoder } => *decoder = initial.clone(),
            Stream::Bare { last, .. } => *last = None,
        }
        self.params.profile = self.profile;
        self.buffer.clear();
    }

    fn codec_info(&self) -> &CodecInfo {
        &CODEC_INFO
    }

    fn codec_params(&self) -> &AudioCodecParameters {
        &self.params
    }

    fn decode_ref(&mut self, packet: &PacketRef<'_>) -> Result<GenericAudioBufferRef<'_>> {
        if let Err(e) = self.decode_data(packet.data) {
            self.buffer.clear();
            return Err(e);
        }
        if self.gapless {
            let frames = self.buffer.frames();
            let trim =
                |trim| usize::try_from(self.output_samples(trim)).map_or(frames, |n| n.min(frames));
            let (start, end) = (trim(packet.trim_start), trim(packet.trim_end));
            self.buffer.trim(start, end.min(frames - start));
        }
        Ok(GenericAudioBufferRef::from(&self.buffer))
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> GenericAudioBufferRef<'_> {
        GenericAudioBufferRef::from(&self.buffer)
    }
}

impl RegisterableAudioDecoder for AacDecoder {
    fn try_registry_new(
        params: &AudioCodecParameters,
        opts: &AudioDecoderOptions,
    ) -> Result<Box<dyn AudioDecoder>> {
        Ok(Box::new(Self::try_new(params, opts)?))
    }

    fn supported_codecs() -> &'static [SupportedAudioCodec] {
        &[SupportedAudioCodec {
            id: CODEC_ID_AAC,
            info: CODEC_INFO,
        }]
    }
}

/// Symphonia's error for `error`.
fn error(error: Error) -> SymphoniaError {
    match error {
        Error::Truncated => SymphoniaError::DecodeError("aac: the data ends within its syntax"),
        Error::Invalid(invalid) => SymphoniaError::DecodeError(invalid.reason()),
        Error::Unsupported(unsupported) => SymphoniaError::Unsupported(match unsupported {
            Unsupported::Profile(_) => "aac: an MPEG-2 AAC profile other than Low Complexity",
            Unsupported::ObjectType(_) => "aac: an audio object type other than AAC LC, SBR and PS",
            Unsupported::FrameLength(_) => "aac: frames of other than 1024 samples",
            Unsupported::CoreCoder => "aac: AAC that depends on a core coder",
            _ => "aac: a tool that aac-decoder does not decode",
        }),
        _ => SymphoniaError::DecodeError("aac: the data could not be decoded"),
    }
}

/// Symphonia's position of `speaker`, in a configuration that has
/// `rear_surround` speakers or not.
//
// The surround speakers of 5.1 are Symphonia's rear speakers, as in its
// MPEG layouts, unless the configuration also has rear surround speakers
// (7.1 Back), when they are its side speakers.
fn position(speaker: Speaker, rear_surround: bool) -> Option<Position> {
    Some(match speaker {
        Speaker::FrontCenter => Position::FRONT_CENTER,
        Speaker::FrontLeft => Position::FRONT_LEFT,
        Speaker::FrontRight => Position::FRONT_RIGHT,
        Speaker::FrontLeftCenter => Position::FRONT_LEFT_CENTER,
        Speaker::FrontRightCenter => Position::FRONT_RIGHT_CENTER,
        Speaker::SurroundLeft if rear_surround => Position::SIDE_LEFT,
        Speaker::SurroundRight if rear_surround => Position::SIDE_RIGHT,
        Speaker::SurroundLeft => Position::REAR_LEFT,
        Speaker::SurroundRight => Position::REAR_RIGHT,
        Speaker::SideSurroundLeft => Position::SIDE_LEFT,
        Speaker::SideSurroundRight => Position::SIDE_RIGHT,
        Speaker::RearSurroundLeft => Position::REAR_LEFT,
        Speaker::RearSurroundRight => Position::REAR_RIGHT,
        Speaker::RearCenter => Position::REAR_CENTER,
        Speaker::LowFrequency | Speaker::LowFrequencyLeft => Position::LFE1,
        Speaker::LowFrequencyRight => Position::LFE2,
        Speaker::TopFrontCenter => Position::TOP_FRONT_CENTER,
        Speaker::TopFrontLeft => Position::TOP_FRONT_LEFT,
        Speaker::TopFrontRight => Position::TOP_FRONT_RIGHT,
        Speaker::TopSideLeft => Position::TOP_SIDE_LEFT,
        Speaker::TopSideRight => Position::TOP_SIDE_RIGHT,
        Speaker::TopCenter => Position::TOP_CENTER,
        Speaker::TopRearLeft => Position::TOP_REAR_LEFT,
        Speaker::TopRearRight => Position::TOP_REAR_RIGHT,
        Speaker::TopRearCenter => Position::TOP_REAR_CENTER,
        Speaker::BottomFrontCenter => Position::BOTTOM_FRONT_CENTER,
        Speaker::BottomFrontLeft => Position::BOTTOM_FRONT_LEFT,
        Speaker::BottomFrontRight => Position::BOTTOM_FRONT_RIGHT,
        _ => return None,
    })
}

/// The `count` channels of `speakers`, where given, in Symphonia, and the
/// plane of each, in the order of the decoder's channels.
fn channels(count: usize, speakers: Option<&[Speaker]>) -> (Channels, Vec<usize>) {
    let discrete = || {
        let channels = u16::try_from(count).unwrap_or(u16::MAX);
        (Channels::Discrete(channels), (0..count).collect())
    };
    let Some(speakers) = speakers.filter(|speakers| speakers.len() == count) else {
        return discrete();
    };
    let rear_surround = speakers.contains(&Speaker::RearSurroundLeft);
    let mut mask = Position::empty();
    let mut positions = Vec::with_capacity(speakers.len());
    for &speaker in speakers {
        match position(speaker, rear_surround) {
            Some(position) if !mask.intersects(position) => {
                mask |= position;
                positions.push(position);
            }
            _ => return discrete(),
        }
    }
    // Symphonia's planes are in the order of the positions' bits.
    let planes = positions
        .iter()
        .map(|p| (mask.bits() & (p.bits() - 1)).count_ones() as usize)
        .collect();
    (Channels::Positioned(mask), planes)
}

/// Puts `interleaved`, the samples of `count` channels of `speakers`, where
/// given, at `rate` Hz, in `buffer`, which it remakes where their channels,
/// sampling frequency or number need it.
fn render(
    buffer: &mut AudioBuffer<f32>,
    interleaved: &[f32],
    count: usize,
    speakers: Option<&[Speaker]>,
    rate: u32,
) {
    if count == 0 {
        // A stream of ADTS frames whose channels its first
        // program_config_element() gives, which is still to come.
        *buffer = AudioBuffer::default();
        return;
    }
    let (channels, planes) = channels(count, speakers);
    let spec = AudioSpec::new(rate, channels);
    let frames = interleaved.len() / count;
    if *buffer.spec() != spec || buffer.capacity() < frames {
        *buffer = AudioBuffer::new(spec, frames);
    }
    buffer.clear();
    buffer.render_uninit(Some(frames));
    for (channel, &plane) in planes.iter().enumerate() {
        let Some(plane) = buffer.plane_mut(plane) else {
            continue;
        };
        let samples = interleaved.iter().skip(channel).step_by(count);
        for (sample, &value) in plane.iter_mut().zip(samples) {
            *sample = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use symphonia_core::codecs::registry::CodecRegistry;
    use symphonia_core::common::Tier;
    use symphonia_core::units::{Duration, Timestamp};

    use super::*;

    /// The bytes of `digits`, binary digits with spaces between fields,
    /// zero-padded to a byte.
    fn bytes(digits: &str) -> Vec<u8> {
        let bits: Vec<u8> = digits
            .bytes()
            .filter(|b| *b != b' ')
            .map(|b| b - b'0')
            .collect();
        bits.chunks(8)
            .map(|byte| (0..8).fold(0, |acc, i| (acc << 1) | byte.get(i).copied().unwrap_or(0)))
            .collect()
    }

    /// A silent long `individual_channel_stream()` of no bands.
    const SILENT: &str = "01100100 0 00 0 000000 0 0 0 0";

    /// A block of one silent single channel element.
    fn mono_block() -> Vec<u8> {
        bytes(&format!("000 0000 {SILENT} 111"))
    }

    /// A block of one silent channel pair element.
    fn stereo_block() -> Vec<u8> {
        bytes(&format!("001 0000 0 {SILENT} {SILENT} 111"))
    }

    /// A block of one silent single channel element, with an SBR payload
    /// that carries no header.
    fn sbr_block() -> Vec<u8> {
        bytes(&format!("000 0000 {SILENT} 110 0001 1101 0000 111"))
    }

    /// An ADTS frame of MPEG-4 AAC LC at 48 kHz, of channel configuration
    /// `channels`, without CRC, of `block`.
    fn adts(channels: u8, block: &[u8]) -> Vec<u8> {
        let length = 7 + block.len();
        let header = format!(
            "111111111111 0 00 1 01 0011 0 {channels:03b} 0 0 0 0 {length:013b} 11111111111 00"
        );
        [bytes(&header), block.to_vec()].concat()
    }

    fn packet(data: &[u8]) -> PacketRef<'_> {
        PacketRef::new(0, Timestamp::new(0), Duration::new(1024), data)
    }

    /// The codec parameters of AAC, with `extra_data`.
    fn params(extra_data: Option<Vec<u8>>) -> AudioCodecParameters {
        let mut params = AudioCodecParameters::new();
        params.for_codec(CODEC_ID_AAC);
        if let Some(extra_data) = extra_data {
            params.with_extra_data(extra_data.into_boxed_slice());
        }
        params
    }

    /// The codec parameters of AAC without extra data, at `rate` Hz, of
    /// `channels`, as a reader of ADTS gives them.
    fn bare(rate: u32, channels: Option<Channels>) -> AudioCodecParameters {
        let mut params = params(None);
        params.with_sample_rate(rate);
        if let Some(channels) = channels {
            params.with_channels(channels);
        }
        params
    }

    const STEREO: Position = Position::FRONT_LEFT.union(Position::FRONT_RIGHT);

    /// An `AudioSpecificConfig` of AAC LC in mono at 48 kHz.
    fn mono_config() -> Vec<u8> {
        bytes("00010 0011 0001 000")
    }

    #[test]
    fn a_registry_makes_it_for_aac() {
        let mut codecs = CodecRegistry::new();
        codecs.register_audio_decoder_at_tier::<AacDecoder>(Tier::Preferred);
        let opts = AudioDecoderOptions::default();
        let mut decoder = codecs
            .make_audio_decoder(&params(Some(mono_config())), &opts)
            .unwrap();
        let buffer = decoder.decode_ref(&packet(&mono_block())).unwrap();
        let spec = buffer.spec();
        assert_eq!(spec.rate(), 48_000);
        assert_eq!(
            spec.channels(),
            &Channels::Positioned(Position::FRONT_CENTER)
        );
        assert_eq!(buffer.frames(), 1024);
        assert_eq!(
            decoder.codec_params().channels,
            Some(Channels::Positioned(Position::FRONT_CENTER))
        );
    }

    #[test]
    fn other_codecs_and_configurations_are_refused() {
        let opts = AudioDecoderOptions::default();
        let mut mp3 = params(None);
        mp3.for_codec(symphonia_core::codecs::audio::well_known::CODEC_ID_MP3);
        assert!(AacDecoder::try_new(&mp3, &opts).is_err());
        // AAC Main.
        let main = params(Some(bytes("00001 0011 0001 000")));
        assert!(matches!(
            AacDecoder::try_new(&main, &opts),
            Err(SymphoniaError::Unsupported(_))
        ));
    }

    #[test]
    fn without_extra_data_packets_are_adts_frames() {
        let opts = AudioDecoderOptions::default();
        let mut decoder = AacDecoder::try_new(&params(None), &opts).unwrap();
        let frame = adts(2, &stereo_block());
        let buffer = decoder.decode_ref(&packet(&frame)).unwrap();
        let stereo = Position::FRONT_LEFT | Position::FRONT_RIGHT;
        assert_eq!(buffer.spec().channels(), &Channels::Positioned(stereo));
        assert_eq!(buffer.frames(), 1024);
        // Nor is a raw block decoded without the track's sampling
        // frequency.
        assert!(matches!(
            decoder.decode_ref(&packet(&stereo_block())),
            Err(SymphoniaError::DecodeError(_))
        ));
    }

    #[test]
    fn without_extra_data_raw_blocks_decode_at_the_tracks_rate_and_channels() {
        let opts = AudioDecoderOptions::default();
        let stereo = bare(48_000, Some(Channels::Positioned(STEREO)));
        let mut decoder = AacDecoder::try_new(&stereo, &opts).unwrap();
        for _ in 0..2 {
            let buffer = decoder.decode_ref(&packet(&stereo_block())).unwrap();
            assert_eq!(buffer.spec().channels(), &Channels::Positioned(STEREO));
            assert_eq!((buffer.spec().rate(), buffer.frames()), (48_000, 1024));
        }
        assert_eq!(decoder.codec_params().profile, Some(CODEC_PROFILE_AAC_LC));
        // Whose channels are not given: those of the first block, whose
        // pair is that of the front speakers.
        let mut decoder = AacDecoder::try_new(&bare(48_000, None), &opts).unwrap();
        let buffer = decoder.decode_ref(&packet(&stereo_block())).unwrap();
        assert_eq!(buffer.spec().channels(), &Channels::Positioned(STEREO));
        // Of two pairs, the speakers are not named.
        let quad = bytes(&format!(
            "001 0000 0 {SILENT} {SILENT} 001 0001 0 {SILENT} {SILENT} 111"
        ));
        let mut decoder = AacDecoder::try_new(&bare(48_000, None), &opts).unwrap();
        let buffer = decoder.decode_ref(&packet(&quad)).unwrap();
        assert_eq!(buffer.spec().channels(), &Channels::Discrete(4));
        // Discrete channels give the configuration of as many.
        let discrete = bare(48_000, Some(Channels::Discrete(2)));
        let mut decoder = AacDecoder::try_new(&discrete, &opts).unwrap();
        let buffer = decoder.decode_ref(&packet(&stereo_block())).unwrap();
        assert_eq!(buffer.spec().channels(), &Channels::Positioned(STEREO));
        // SBR, which the first block signals.
        let mono = bare(48_000, Some(Channels::Positioned(Position::FRONT_CENTER)));
        let mut decoder = AacDecoder::try_new(&mono, &opts).unwrap();
        let buffer = decoder.decode_ref(&packet(&sbr_block())).unwrap();
        assert_eq!((buffer.spec().rate(), buffer.frames()), (96_000, 2048));
        assert_eq!(decoder.codec_params().sample_rate, Some(96_000));
        assert_eq!(decoder.codec_params().profile, Some(CODEC_PROFILE_AAC_HE));
        // A track of a sampling frequency that no stream has.
        assert!(AacDecoder::try_new(&bare(0, None), &opts).is_err());
    }

    #[test]
    fn without_extra_data_adts_frames_and_raw_blocks_each_start_the_stream() {
        let opts = AudioDecoderOptions::default();
        let stereo = bare(48_000, Some(Channels::Positioned(STEREO)));
        let mut decoder = AacDecoder::try_new(&stereo, &opts).unwrap();
        // A frame that fails leaves no stream.
        let mut broken = adts(2, &stereo_block());
        broken.truncate(9);
        assert!(decoder.decode_ref(&packet(&broken)).is_err());
        decoder.decode_ref(&packet(&stereo_block())).unwrap();
        // A frame of SBR starts its stream, and raises the profile.
        let buffer = decoder.decode_ref(&packet(&adts(1, &sbr_block()))).unwrap();
        assert_eq!(buffer.spec().rate(), 96_000);
        assert_eq!(decoder.codec_params().profile, Some(CODEC_PROFILE_AAC_HE));
        // A raw block starts the track's stream again, without SBR.
        let buffer = decoder.decode_ref(&packet(&stereo_block())).unwrap();
        assert_eq!(buffer.spec().rate(), 48_000);
        assert_eq!(decoder.codec_params().profile, Some(CODEC_PROFILE_AAC_LC));
        // An ADTS frame of a profile it does not decode.
        let mut main = adts(2, &stereo_block());
        main[2] &= 0x3F;
        assert!(matches!(
            decoder.decode_ref(&packet(&main)),
            Err(SymphoniaError::Unsupported(_))
        ));
        decoder.reset();
        let buffer = decoder.decode_ref(&packet(&stereo_block())).unwrap();
        assert_eq!(buffer.frames(), 1024);
    }

    #[test]
    fn channels_give_the_configuration_of_as_many() {
        let configuration = |count| channel_configuration(Some(&Channels::Discrete(count)));
        let expected = [(1, 1), (2, 2), (6, 6), (7, 11), (8, 7), (9, 0), (24, 13)];
        for (count, expected) in expected {
            assert_eq!(configuration(count), expected, "{count}");
        }
        assert_eq!(channel_configuration(None), 0);
        let side = Position::FRONT_LEFT
            | Position::FRONT_RIGHT
            | Position::FRONT_CENTER
            | Position::SIDE_LEFT
            | Position::SIDE_RIGHT
            | Position::LFE1;
        assert_eq!(channel_configuration(Some(&Channels::Positioned(side))), 6);
    }

    #[test]
    fn an_error_empties_the_buffer_and_leaves_the_stream_as_it_was() {
        let opts = AudioDecoderOptions::default();
        let mut decoder = AacDecoder::try_new(&params(Some(mono_config())), &opts).unwrap();
        decoder.decode_ref(&packet(&mono_block())).unwrap();
        assert!(matches!(
            decoder.decode_ref(&packet(&stereo_block())),
            Err(SymphoniaError::DecodeError(_))
        ));
        assert_eq!(decoder.last_decoded().frames(), 0);
        assert_eq!(
            decoder.decode_ref(&packet(&mono_block())).unwrap().frames(),
            1024
        );
    }

    #[test]
    fn the_profile_rises_with_the_tools_decoded() {
        let opts = AudioDecoderOptions::default();
        let profile = |decoder: &AacDecoder| decoder.codec_params().profile;
        // That of the configuration, of AAC LC, SBR, or PS.
        for (config, expected) in [
            (mono_config(), CODEC_PROFILE_AAC_LC),
            (
                bytes("00101 0110 0001 0011 00010 000"),
                CODEC_PROFILE_AAC_HE,
            ),
            (
                bytes("11101 0110 0001 0011 00010 000"),
                CODEC_PROFILE_AAC_HE_V2,
            ),
        ] {
            let decoder = AacDecoder::try_new(&params(Some(config)), &opts).unwrap();
            assert_eq!(profile(&decoder), Some(expected));
        }
        // Never below the track's.
        let mut track = params(Some(mono_config()));
        track.with_profile(CODEC_PROFILE_AAC_HE);
        let mut decoder = AacDecoder::try_new(&track, &opts).unwrap();
        decoder.decode_ref(&packet(&mono_block())).unwrap();
        assert_eq!(profile(&decoder), Some(CODEC_PROFILE_AAC_HE));
        // SBR in the first ADTS frame, and then a header of another stream,
        // without it.
        let mut decoder = AacDecoder::try_new(&params(None), &opts).unwrap();
        assert_eq!(profile(&decoder), None);
        let buffer = decoder.decode_ref(&packet(&adts(1, &sbr_block()))).unwrap();
        assert_eq!(buffer.spec().rate(), 96_000);
        assert_eq!(profile(&decoder), Some(CODEC_PROFILE_AAC_HE));
        decoder
            .decode_ref(&packet(&adts(1, &mono_block())))
            .unwrap();
        assert_eq!(profile(&decoder), Some(CODEC_PROFILE_AAC_HE));
        decoder
            .decode_ref(&packet(&adts(2, &stereo_block())))
            .unwrap();
        assert_eq!(profile(&decoder), Some(CODEC_PROFILE_AAC_LC));
        decoder.reset();
        assert_eq!(profile(&decoder), None);
    }

    #[test]
    fn gapless_decoding_trims_packets() {
        let mut trimmed = packet(&[]);
        let block = mono_block();
        trimmed.data = &block;
        trimmed.trim_start = Duration::new(100);
        trimmed.trim_end = Duration::new(24);
        let config = params(Some(mono_config()));
        let mut gapless = AacDecoder::try_new(&config, &AudioDecoderOptions::default()).unwrap();
        assert_eq!(gapless.decode_ref(&trimmed).unwrap().frames(), 900);
        let opts = AudioDecoderOptions::default().gapless(false);
        let mut whole = AacDecoder::try_new(&config, &opts).unwrap();
        assert_eq!(whole.decode_ref(&trimmed).unwrap().frames(), 1024);
        // A trim beyond the packet leaves nothing.
        trimmed.trim_start = Duration::new(u64::MAX);
        assert_eq!(gapless.decode_ref(&trimmed).unwrap().frames(), 0);
    }

    #[test]
    fn gapless_trims_are_scaled_to_the_output_rate() {
        let opts = AudioDecoderOptions::default();
        let block = sbr_block();
        let mut trimmed = packet(&block);
        trimmed.trim_start = Duration::new(100);
        trimmed.trim_end = Duration::new(25);
        // SBR at 48 kHz over AAC LC at 24 kHz, whose rate the track gives,
        // or that of the output, or none.
        let config = bytes("00101 0110 0001 0011 00010 000");
        for (rate, expected) in [
            (Some(24_000), 2048 - 250),
            (Some(48_000), 2048 - 125),
            (None, 2048 - 125),
        ] {
            let mut params = params(Some(config.clone()));
            if let Some(rate) = rate {
                params.with_sample_rate(rate);
            }
            let mut decoder = AacDecoder::try_new(&params, &opts).unwrap();
            let buffer = decoder.decode_ref(&trimmed).unwrap();
            assert_eq!(buffer.spec().rate(), 48_000);
            assert_eq!(buffer.frames(), expected, "{rate:?}");
        }
        // Rounded to the nearest sample: at 36 kHz, 100 and 25 are 133 1/3
        // and 33 1/3 at 48 kHz.
        let mut params = params(Some(config.clone()));
        params.with_sample_rate(36_000);
        let mut decoder = AacDecoder::try_new(&params, &opts).unwrap();
        assert_eq!(
            decoder.decode_ref(&trimmed).unwrap().frames(),
            2048 - 133 - 33
        );
        // Without extra data, where SBR is found in the first block.
        let mut decoder = AacDecoder::try_new(&bare(48_000, None), &opts).unwrap();
        assert_eq!(decoder.decode_ref(&trimmed).unwrap().frames(), 2048 - 250);
        // A trim beyond the packet, however scaled, leaves nothing.
        trimmed.trim_start = Duration::new(u64::MAX);
        let mut decoder = AacDecoder::try_new(&bare(48_000, None), &opts).unwrap();
        assert_eq!(decoder.decode_ref(&trimmed).unwrap().frames(), 0);
    }

    #[test]
    fn channels_take_their_positions_planes() {
        use Speaker::*;
        // 5.1: center, left, right, left and right surround, LFE.
        let speakers = [
            FrontCenter,
            FrontLeft,
            FrontRight,
            SurroundLeft,
            SurroundRight,
            LowFrequency,
        ];
        let interleaved: Vec<f32> = (0..2).flat_map(|_| (0..6).map(|c| c as f32)).collect();
        let mut buffer = AudioBuffer::default();
        render(&mut buffer, &interleaved, 6, Some(&speakers), 48_000);
        let expected = [
            (Position::FRONT_LEFT, 1.0),
            (Position::FRONT_RIGHT, 2.0),
            (Position::FRONT_CENTER, 0.0),
            (Position::LFE1, 5.0),
            (Position::REAR_LEFT, 3.0),
            (Position::REAR_RIGHT, 4.0),
        ];
        let mask = expected
            .iter()
            .fold(Position::empty(), |mask, (p, _)| mask | *p);
        assert_eq!(buffer.spec().channels(), &Channels::Positioned(mask));
        for (plane, (_, value)) in expected.iter().enumerate() {
            assert_eq!(buffer.plane(plane).unwrap(), [*value; 2], "{plane}");
        }
        // Without speakers, the channels stay in order.
        render(&mut buffer, &interleaved, 6, None, 48_000);
        assert_eq!(buffer.spec().channels(), &Channels::Discrete(6));
        for plane in 0..6 {
            assert_eq!(buffer.plane(plane).unwrap(), [plane as f32; 2]);
        }
    }

    #[test]
    fn surround_speakers_beside_rear_surround_ones_are_at_the_sides() {
        use Speaker::*;
        let back = [
            FrontCenter,
            FrontLeft,
            FrontRight,
            SurroundLeft,
            SurroundRight,
            RearSurroundLeft,
            RearSurroundRight,
            LowFrequency,
        ];
        let (channels, _) = channels(8, Some(&back));
        let Channels::Positioned(mask) = channels else {
            panic!("{channels:?}");
        };
        assert!(mask.contains(Position::SIDE_LEFT | Position::REAR_LEFT));
        assert_eq!(mask.bits().count_ones(), 8);
    }

    /// The digits of a `program_config_element()` at the start of a block,
    /// with its `ID_PCE`, of these front, side and back elements, each by
    /// whether it is a pair, with tags from 0 in order, and `lfe` LFEs.
    fn pce(front: &[bool], side: &[bool], back: &[bool], lfe: usize) -> String {
        let mut digits = format!(
            "101 0000 01 0011 {:04b} {:04b} {:04b} {lfe:02b} 000 0000 0 0 0",
            front.len(),
            side.len(),
            back.len()
        );
        for (tag, &pair) in front.iter().chain(side).chain(back).enumerate() {
            digits += &format!(" {} {tag:04b}", u8::from(pair));
        }
        for tag in 0..lfe {
            digits += &format!(" {tag:04b}");
        }
        // byte_alignment() from the start of the block, and no comment.
        let bits = digits.bytes().filter(|&c| c != b' ').count();
        digits + " " + &"0".repeat(bits.next_multiple_of(8) - bits) + " 00000000 "
    }

    /// The block of a program of these front, side and back elements and
    /// `lfe` LFEs, with its silent elements.
    fn program_block(front: &[bool], side: &[bool], back: &[bool], lfe: usize) -> Vec<u8> {
        let mut digits = pce(front, side, back, lfe);
        for (tag, &pair) in front.iter().chain(side).chain(back).enumerate() {
            digits += &match pair {
                true => format!("001 {tag:04b} 0 {SILENT} {SILENT} "),
                false => format!("000 {tag:04b} {SILENT} "),
            };
        }
        for tag in 0..lfe {
            digits += &format!("011 {tag:04b} {SILENT} ");
        }
        bytes(&(digits + "111"))
    }

    #[test]
    fn a_program_positions_its_channels() {
        const SCE: bool = false;
        const CPE: bool = true;
        let five_one = Position::FRONT_LEFT
            | Position::FRONT_RIGHT
            | Position::FRONT_CENTER
            | Position::LFE1
            | Position::REAR_LEFT
            | Position::REAR_RIGHT;
        // The front, side and back elements, each by whether it is a pair,
        // the LFEs, and the channels.
        type Case = (
            &'static [bool],
            &'static [bool],
            &'static [bool],
            usize,
            Channels,
        );
        let cases: &[Case] = &[
            (&[CPE], &[], &[], 0, Channels::Positioned(STEREO)),
            (&[SCE, CPE], &[], &[CPE], 1, Channels::Positioned(five_one)),
            // 7.1, of side and back channels.
            (
                &[SCE, CPE],
                &[CPE],
                &[CPE],
                1,
                Channels::Positioned(five_one | Position::SIDE_LEFT | Position::SIDE_RIGHT),
            ),
            // A single channel and an LFE.
            (
                &[SCE],
                &[],
                &[],
                1,
                Channels::Positioned(Position::FRONT_CENTER | Position::LFE1),
            ),
            // Three pairs in front, which the standard does not place.
            (&[CPE, CPE, CPE], &[], &[], 0, Channels::Discrete(6)),
        ];
        let opts = AudioDecoderOptions::default();
        for (front, side, back, lfe, expected) in cases {
            let mut decoder = AacDecoder::try_new(&params(None), &opts).unwrap();
            let frame = adts(0, &program_block(front, side, back, *lfe));
            let buffer = decoder.decode_ref(&packet(&frame)).unwrap();
            let groups = (front, side, back, lfe);
            assert_eq!(buffer.spec().channels(), expected, "{groups:?}");
            assert_eq!(decoder.codec_params().channels.as_ref(), Some(expected));
        }
    }

    #[test]
    fn the_channels_of_programs_take_their_positions_planes() {
        use Speaker::*;
        // The speakers that the decoder names for programs, in the order of
        // its channels, and the planes of Symphonia that they take, in the
        // order of its positions' bits.
        let cases: &[(&[Speaker], &[usize])] = &[
            // 5.1 of a front center, a front pair, a back pair, and an LFE:
            // FL FR FC LFE1 RL RR.
            (
                &[
                    FrontCenter,
                    FrontLeft,
                    FrontRight,
                    SurroundLeft,
                    SurroundRight,
                    LowFrequency,
                ],
                &[2, 0, 1, 4, 5, 3],
            ),
            // 7.1, two pairs at the back: FL FR FC LFE1 RL RR SL SR.
            (
                &[
                    FrontCenter,
                    FrontLeft,
                    FrontRight,
                    SurroundLeft,
                    SurroundRight,
                    RearSurroundLeft,
                    RearSurroundRight,
                    LowFrequency,
                ],
                &[2, 0, 1, 6, 7, 4, 5, 3],
            ),
            // 7.1, of side and back channels, and a rear center.
            (
                &[
                    FrontCenter,
                    FrontLeft,
                    FrontRight,
                    SideSurroundLeft,
                    SideSurroundRight,
                    RearSurroundLeft,
                    RearSurroundRight,
                    RearCenter,
                    LowFrequency,
                ],
                &[2, 0, 1, 7, 8, 4, 5, 6, 3],
            ),
            // A back pair of two SCEs, the rear surround speakers.
            (
                &[FrontLeft, FrontRight, RearSurroundLeft, RearSurroundRight],
                &[0, 1, 2, 3],
            ),
        ];
        for &(speakers, expected) in cases {
            let (channels, planes) = channels(speakers.len(), Some(speakers));
            assert!(matches!(channels, Channels::Positioned(_)), "{speakers:?}");
            assert_eq!(planes, expected, "{speakers:?}");
        }
    }
}
