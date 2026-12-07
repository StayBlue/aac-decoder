# Changelog

## Unreleased

- The codec parameters' profile is that of the `AudioSpecificConfig`, and
  rises to HE-AAC or HE-AAC v2 with the first packet decoded with SBR, or
  with parametric stereo.

## 0.0.1

- A Symphonia `AudioDecoder` of AAC-LC, HE-AAC and HE-AAC v2, for
  symphonia-core 0.6.
