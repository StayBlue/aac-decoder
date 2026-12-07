# Instructions for agents working on aac-decoder

Each entry below is an explicit decision by the project's owner, with when and
how it was made.

## Changing this file

Additions and changes to this file require an explicit decision by the user.
Do not add or change an entry because it seems to follow from the user's
intent, from a choice made for one case, or from how earlier work was done. An
agent may propose an entry, but must ask and wait for the user to decide.

*User, 2026-12-06, when this file was created, as in chelys: the wording was
proposed by the agent and approved by the user.*

## Clean room

aac-decoder is implemented from ISO/IEC 13818-7:2006 and ISO/IEC 14496-3:2019,
and their official corrigenda, only, and tested from ISO/IEC 14496-26:2024
(see "Conformance testing").

- 13818-7 is followed for the AAC-LC bitstream, ADTS and the decoding
  process. 14496-3 is followed for what MPEG-4 adds to AAC-LC: the
  `AudioSpecificConfig`, perceptual noise substitution (PNS), SBR (4.6.18)
  and PS (Annex 8.A, with what it refers to in Subpart 8).
- Do not read, or reproduce from memory, the source code or internals of
  other AAC decoders and encoders, for example FAAD2, ffmpeg, FDK AAC,
  libxaac, Helix AAC, symphonia, FAAC and the reference software of ISO/IEC
  13818-5 and 14496-5.
- Other decoders and encoders may be used only as black boxes: run them as
  separate programs and use only their observable output.

*User, 2026-12-06, when the project was started, from chelys's "Clean room"
and "AAC" entries: the wording was proposed by the agent and approved by the
user.*

## chelys as a source

chelys, whose `chelys-aac` crate encodes AAC, is implemented from the same
standards under the same clean-room rules, so its code may be read and
copied: in particular
its transcriptions of the standards' tables (Huffman codebooks, scalefactor
band offsets, SBR and PS tables, windows), which were proofread against the
standards' pages, and its test-only readers of the bitstream
(`chelys-aac/src/noiseless/decoder.rs`, `sbr/decoder.rs`, `ps/decoder.rs`).
Code taken from it keeps its `Spec gap:` and `Spec reading:` markers, and
these are checked again where the decoder reads more of the syntax than
chelys's encoder writes. chelys's encoder choices (Annex C, 4.B.18, 8.C.6)
concern only the encoder and are not a source for decoding.

*User, 2026-12-06, when the reuse of chelys's readers was left to the agent:
the wording was proposed by the agent and approved by the user.*

## Scope

The decoder decodes AAC-LC, alone, with SBR ("HE-AAC"), or with SBR and PS
("HE-AAC v2"), with 1024-sample frames. It accepts ADTS frames, and
`raw_data_block()` payloads with the `AudioSpecificConfig` the caller gives,
as a demuxer of another container would give them, or, where none describes
them, with the sampling frequency and channel configuration the caller
gives. It gives PCM samples as 32-bit floats, and does not resample, downmix
or apply gain.

- Reading files, or containers such as MP4, Matroska, LATM/LOAS or ADIF, is
  out of scope. Ask before adding one.
- Ask before adding any other object type or tool, for example AAC Main,
  SSR or LTP, error resilience, AAC-LD or ELD, USAC, 960-sample frames, or
  the downmix of a `program_config_element()`.

*User, 2026-12-06, when the project was started: the wording was proposed by
the agent and approved by the user. User, 2026-12-07, when raw blocks
without a configuration were decided: their clause was proposed by the agent
and approved by the user.*

## Untrusted input

The bitstream is untrusted. On any input, the decoder returns samples or an
error; it never panics, reads out of bounds, loops without end or allocates
without bound. The parsers are fuzzed (`cargo fuzz`) for it. How a stream
recovers after an error, such as resynchronizing on the next ADTS header, is
documented on the item that does it. Ask before adding error concealment.

*User, 2026-12-06, when the project was started: the wording was proposed by
the agent and approved by the user.*

## Documenting gaps and readings of the standard

Where the standard leaves something open, or the code reads it other than
literally, say so in a comment at the place where the decision is made,
starting with one of these markers so that a search finds them all:

- `Spec gap:` — the standard does not settle it, and the code makes a choice.
- `Spec reading:` — the code interprets the printed text, departs from it, or
  takes it literally where that needs saying. Give the reason.

Where decoding with a black-box decoder settled such a gap, add "Settled by
decoding with" and name every decoder the evidence was taken from, for
example "Settled by decoding with ffmpeg and FAAD2 (black box)", and name the
test that provides the evidence. Commit such evidence, and the note on its
test, separately from the feature it is for, as a `docs:` commit after it.

*User, 2026-12-06, from chelys's entries: the wording was proposed by the
agent and approved by the user.*

## Conformance testing

The decoder is tested from ISO/IEC 14496-26:2024 and its official
corrigenda, for the object types and tools it implements: its conformance
criteria and test methods, and the test sequences and reference waveforms of
its electronic annex. A decoder passes a test sequence when its output meets
the test method that 14496-26 names for it, compared with the reference
waveform. 14496-26 is a source for testing only; how to decode comes from
13818-7 and 14496-3.

- The test sequences are used as they are given. Where one is in a format
  the decoder does not read, such as the MP4 file format, the test code takes
  its packets and `AudioSpecificConfig` from ffprobe's output
  (`-show_packets -show_data`, `-show_streams -show_data`) and parses only
  that output, not the file's format.
- A test sequence for a tool the decoder does not implement, such as the low
  power SBR decoder or 960-sample frames, is skipped and listed as skipped.
- Where a reference waveform needs a reading of ISO/IEC 13818-7 or 14496-3
  other than their printed text, the reference waveform decides, and the
  code says so with a `Spec reading:` marker that names the test.

*User, 2026-12-06, when ISO/IEC 14496-26:2024 was given: the wording was
proposed by the agent and approved by the user. User, 2026-12-07, when the
coupling gain's reading was settled: the last item was proposed by the agent
and approved by the user.*

## Decoders as oracles

ffmpeg's AAC decoder and FAAD2's (`faad`) may be run as black boxes, both as
evidence for gaps and as references for the decoder's output where no
conformance test sequence covers a case, such as streams from the encoders
under "Test streams". The output is compared within a stated tolerance, not
bit for bit, as the standards do not define a bit-exact output. Where they
disagree with each other, with a reference waveform or with the standard, the
reference waveform decides where one covers the case, and the standard
otherwise, and the code says so with a `Spec reading:` marker. Record the
versions the evidence and the references were taken with (currently ffmpeg
n9.1 and FAAD2 2.11.4) in `EVIDENCE.md`, and update them when they are taken
again with other versions.

*User, 2026-12-06, when the project was started: the wording was proposed by
the agent and approved by the user. User, 2026-12-07, when the coupling
gain's reading was settled: who decides where a reference waveform covers
the case was proposed by the agent and approved by the user.*

## Test streams

Tests may decode streams encoded by encoders run as black boxes, as separate
programs: chelys, ffmpeg's native AAC encoder (`-c:a aac`) for AAC-LC, and
`fdkaac` for HE-AAC and HE-AAC v2. The streams are inputs to the tests, not
evidence of how to decode; the encoders' source code stays under "Clean
room". Record the versions of the encoders used in `EVIDENCE.md`.

*User, 2026-12-06, when the project was started: the wording was proposed by
the agent and approved by the user.*

## Public documentation

The documentation that docs.rs publishes is written for the crate's callers.
A doc comment that rustdoc shows there holds no maintainers' notes: no
`Spec gap:` or `Spec reading:` marker, "Settled by decoding with" evidence,
name of the test that provides it, or decoder version given with such a
note. Such a note goes in a plain `//` comment at the same place. Where the
decision changes what the item does, what it gives or the errors it returns,
its doc comment states that as a fact about the item. The `Cargo.toml`
description names only what callers get.

*User, 2026-12-06, from chelys's entry: the wording was proposed by the agent
and approved by the user.*

## Symphonia adapter

The `aac-decoder-symphonia` crate, in this repository's workspace,
implements symphonia-core's `AudioDecoder` and `RegisterableAudioDecoder`
for aac-decoder's `Decoder`, so that Symphonia's codec registry can decode
with it.

- It uses only aac-decoder's public API, and aac-decoder does not depend on
  Symphonia.
- For it, symphonia-core may be read where it defines the API the adapter
  uses: its public traits, types and constants, and their documentation.
  Its DSP code, and Symphonia's codecs and format readers, stay under
  "Clean room".
- Its tests build their packets themselves, as the conformance tests do.
  Symphonia's codecs and format readers are not linked into them, and run
  only as separate programs, as black boxes.
- It has its own version, released from its own `aac-decoder-symphonia-v*`
  tags with its own changelog, apart from aac-decoder's.

*User, 2026-12-07, when the Symphonia adapter was decided: the wording was
proposed by the agent and approved by the user.*
