# Evidence

The versions of the programs, run as black boxes, that the decoder's
evidence, references and test streams were taken with.

## Encoders of test streams

- ffmpeg n9.1, its native AAC encoder (`-c:a aac`): AAC LC, in
  `tests/encoders.rs`.
- fdkaac 1.0.9, with libfdk-aac 3.0.0: HE-AAC and HE-AAC v2 with CRCs, in
  `tests/encoders.rs`.
