# [S] Fix kodecs-aac encoder scalefactor desync, 7.1 attack bug, and SBR rate table

## Goal

Fix three verified bugs in `kodecs-aac`'s native Rattle core—encoder
scalefactor delta desynchronization (`quantize.rt`), 7.1 surround LFE aliasing
channel 6's attack detector (`encode.rt`), and SBR rejecting `7350 Hz`
(`14700 Hz` SBR) and explicit 24-bit rates accepted by `config.rt`
(`frequency.rt`)—document intentional hierarchical AOT=5 `Signal::Possible`
behavior with a regression test, and close `kodecs-aac`'s fuzzing and parity
gaps.

Non-goals: changing hierarchical AOT=5 mono signaling away from
`ps = Signal::Possible` (ISO/IEC 14496-3 leaves PS unspecified for AOT=5);
moving `CoreDecoder` orchestration into Rattle (tracked in
[kodecs-aac](/quest/m2/shrink-rust-shells/kodecs-aac.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix the three verified `.rt` bugs now and keep hierarchical AOT=5 mono at
  `ps = Signal::Possible` with an explicit regression test (rejected: changing
  AOT=5 to `Signal::Absent`, which breaks real-world `mp4a.40.5` streams with
  in-band PS).

1. **Fix encoder scalefactor delta desynchronization (`kodecs-aac/src/quantize.rt:96-127, 335-345`)**:
   - `quantize()` computes `highest` *before* `smooth(track, grid)` (which can
     raise a band by `+6`) and *before* per-band peak escape clamping (`least`),
     allowing adjacent coded bands to differ by `> 60`.
   - `emit()` (`quantize.rt:341-343`) clamps the coded delta to `[-60, 60]`
     **but sets `last = scale` unclamped**, desynchronizing the decoder's
     running scalefactor by `|scale - last| - 60` (1.5 dB/step) and even
     driving decoder `sf > 255` (undecodable `Error::Invalid`).
   - Enforce `|scale[b] - scale[prev]| <= REACH (60)` across all coded bands
     after `smooth` and `least` (or recompute `highest` and propagate the
     reachable band window) *and* update `last += delta` (matching decoder
     semantics) with a unit test encoding a sparse wide-dynamic-range
     multi-tone signal and decoding it cleanly with both `kodecs-aac` and
     FFmpeg.
2. **Fix 7.1 surround LFE corrupting channel 6's attack detector (`kodecs-aac/src/encode.rt:86, 335-345`)**:
   - In `analyze_element`, check `element.kind == LOW` *before* indexing
     `state.voices[first]` so 7.1 LFE (`first = 7`) does not clamp via
     `.min(6)` onto channel 6 and double-step `state.voices[6].watch` on every
     frame. Add a 7.1 regression test verifying channel 6's attack state is
     untouched by LFE.
3. **Fix SBR frequency edges for `7350 Hz` and explicit 24-bit rates (`kodecs-aac/src/frequency.rt:29-43`)**:
   - Map `rate` in `frequency::edges` using ISO/IEC 14496-3 Table 4.180
     frequency ranges (matching `bands::offsets` and `tns::limit`) instead of
     only 12 exact integers, so `7350 Hz` (`14700 Hz` SBR) and explicit 24-bit
     rates accepted by `config.rt` do not fail with `Error::Unsupported` on the
     first SBR header.
4. **Add regression test for AOT=5 and expand fuzzing/parity**:
   - Add an explicit test locking in hierarchical AOT=5 mono
     (`ps = Signal::Possible`) behavior.
   - Expand `kodecs-aac/src/fuzz.rs` so `aac_decode` fuzzes variable-length
     ASCs (>2 bytes: explicit SBR/PS, PCE), multi-frame stateful decoding, and
     `decode_planar`; `aac_encode` fuzzes `encode_planar`, `reset()`, and
     sparse multi-tone signals with wide inter-band dynamic range; and
     `AdtsDecoder` multi-frame decoding is fuzzed.
   - Add `sbr`/`ps` cases to `kodecs-aac-harness/examples/parity.rs` so WASM
     and interpreter parity cover HE-AAC.
5. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-aac/mir/`
     records.
   - Run before/after `swole` AAC encode/decode speed checks (`kodecs-aac-harness`)
     per `AGENTS.md`, plus `nix develop --command just ci` and
     `just rattle-package kodecs-aac`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Related

- [kodecs-aac](/quest/m2/shrink-rust-shells/kodecs-aac.md) - `m2` `CoreDecoder` shell shrink, `Decoder::reset()`, and ADTS CRC verification
