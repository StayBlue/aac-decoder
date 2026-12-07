# Changelog

## Unreleased

- The channels of a stream whose `program_config_element()`, or whose
  first `raw_data_block()`, places their speakers are positioned, rather
  than discrete.
- The codec parameters' profile is that of the `AudioSpecificConfig`, and
  rises to HE-AAC or HE-AAC v2 with the first packet decoded with SBR, or
  with parametric stereo.
- Packets of tracks without extra data, as readers of ADTS give them, are
  decoded as `raw_data_block()`s at the track's sampling frequency and
  channels, and as ADTS frames where they start with an ADTS header.
- Gapless trims are counted at the track's sampling frequency, and scaled to
  the output's where SBR doubles it.

## 0.0.1

- A Symphonia `AudioDecoder` of AAC-LC, HE-AAC and HE-AAC v2, for
  symphonia-core 0.6.
