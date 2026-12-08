# [M] Close Opus differential/bench gaps and add H.265 conformance and FFmpeg checks

## Goal

Fill the remaining differential, conformance, and benchmark blind spots in
`kodecs-opus-harness` and `kodecs-h265` so edge cases and header-parsing
optimizations are continuously verified against upstream references.

## Plan

Implementation:

- **`kodecs-opus-harness` coverage and benchmark gaps**:
  - Add differential tests for mid-stream `set_bitrate`, `set_signal`, and
    `set_dtx` mutations, `OPUS_GET_*` parity (`bitrate`, `in_dtx`, `lookahead`),
    error-parity checks for invalid `Decoder::new` / `Encoder::new` /
    `encode_float` / `decode_float` arguments, and synthetic test signals
    exercising pure sine tones (`tone_detect`), impulses, noise, DC offsets,
    hard-panned stereo, and phase-inverted stereo.
  - Extend decoder differential coverage to multistream at non-48 kHz sample
    rates, random/malformed multistream packets (truncated self-delimited
    streams, mismatched durations, 7.1/8ch mappings), positive/extreme gain
    with PLC/reset, loss at packet 0, PLC > 120 ms, and `Packet::parse_self_delimited`
    against C libopus.
  - Expand `kodecs-opus-harness/benches/opus.rs` to cover PLC/packet loss, DTX,
    `Signal::Auto`, short/long frame sizes (2.5 ms, 10 ms, 40 ms, 60 ms),
    stereo SILK/hybrid, and downsampled decode (8/16/24 kHz).
  - Add Kani proofs for `kodecs-opus` core math/fixed/CWRS/range helpers
    (`math.rs::float2int`/`floor_int`, `silk/fixed.rs`, `celt/cwrs.rs`,
    `range/{decoder,encoder}.rs`) and Verus panic-freedom proofs for
    `safe/packet.rs` and `safe/multistream.rs` `Mapping` indexing.
- **`kodecs-h265` conformance, differential tests, and benchmarks**:
  - Pin a representative set of ITU-T H.265 conformance bitstreams in
    `inputs.txt` (fetched offline like H.264's) and verify `kodecs-h265` parses
    all in-scope base-layer VPS/SPS/PPS/slice headers cleanly.
  - Add differential tests comparing `kodecs-h265`'s parsed VPS/SPS/PPS/slice
    fields against FFmpeg's HEVC parser in `kodecs-h264-reference` (Nightly
    `just reference`).
  - Add `kodecs-h265` header-parsing `swole` benchmarks and Verus panic-freedom
    proofs mirroring `kodecs-h264/src/syntax/`.

## Required

- [Opus robustness](/quest/m1/kodecs-opus-robustness.md) - lands core Opus edge-case fixes and `final_range` first
- [H.265 decouple and bounds](/quest/m1/kodecs-h265-decouple-and-bounds.md) - establishes bounded H.265 parsing before conformance and Verus proofs
