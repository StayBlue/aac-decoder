# aac-decoder-symphonia

A decoder of AAC-LC, HE-AAC (SBR) and HE-AAC v2 (SBR and parametric stereo) for [Symphonia](https://github.com/pdeljanov/Symphonia), backed by [aac-decoder](https://crates.io/crates/aac-decoder).

It decodes the packets of AAC tracks that Symphonia's format readers give: `raw_data_block()`s with the `AudioSpecificConfig` of containers such as MP4 and Matroska, or with only the track's sampling frequency and channels, as readers of ADTS give them; or whole ADTS frames. The samples are 32-bit floats, in Symphonia's channel positions where the stream places its speakers: by its channel configuration, its `program_config_element()`, or the elements of its first `raw_data_block()`.

## Usage

```toml
[dependencies]
aac-decoder-symphonia = "0.0.2"
```

Register the decoder ahead of any other decoder of AAC:

```rust
use aac_decoder_symphonia::AacDecoder;
use symphonia_core::codecs::registry::CodecRegistry;
use symphonia_core::common::Tier;

let mut codecs = CodecRegistry::new();
codecs.register_audio_decoder_at_tier::<AacDecoder>(Tier::Preferred);
```

## License

Licensed under the [MIT License](LICENSE).
