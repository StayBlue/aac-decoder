# Evidence

The versions of the programs, run as black boxes, that the decoder's
evidence, references and test streams were taken with.

## Decoders as evidence

- ffmpeg n9.1 and FAAD2 2.11.4, in chelys's conformance test
  `ffmpeg_and_faad_read_the_escaped_length_of_sbr_payloads`: the length of
  a `fill_element()` whose `count` is 15, in `src/raw_data_block/mod.rs`.
- ffmpeg n9.1 and FAAD2 2.11.4, in
  `the_first_block_decodes_as_ffmpeg_and_faad_decode_it` in
  `conformance/tests/encoders.rs`: what the first window sequence
  overlaps, in `src/filterbank/mod.rs`.
- ffmpeg n9.1 and FAAD2 2.11.4, in
  `ffmpeg_and_faad_ignore_bytes_after_a_block` in
  `conformance/tests/encoders.rs`: bytes after a block within an ADTS
  frame, in `src/raw_data_block/mod.rs`.
- ffmpeg n9.1 and FAAD2 2.11.4, in
  `ffmpeg_and_faad_decode_noise_in_mpeg2_streams` in
  `conformance/tests/encoders.rs`: noise substitution in MPEG-2 streams, in
  `src/raw_data_block/ics.rs`.

- ffmpeg n9.1, in
  `ffmpeg_places_the_channels_of_programs_as_this_decoder_does` in
  `conformance/tests/encoders.rs`: the speakers of the groups of a
  `program_config_element()`, in `src/layout.rs`.

## Decoders as references

- ffmpeg n9.1 and FAAD2 2.11.4: the samples of AAC LC in one channel and
  two, with TNS, M/S and intensity stereo, in
  `conformance/tests/encoders.rs`.
- ffmpeg n9.1: the samples of HE-AAC in one channel and two, and of
  HE-AAC v2, in `conformance/tests/encoders.rs`.

## Encoders of test streams

- ffmpeg n9.1, its native AAC encoder (`-c:a aac`): AAC LC, in one channel
  and two, and in programs of up to eight channels (`-aac_pce 1`), in
  `conformance/tests/encoders.rs`.
- fdkaac 1.0.9, with libfdk-aac 3.0.0: HE-AAC and HE-AAC v2, in
  `conformance/tests/encoders.rs`.
