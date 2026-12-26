# [M] Implement RFC 6716 Opus in-band FEC (LBRR encode and decode) in kodecs-opus

## Goal

Native-Rattle `kodecs-opus` supports standard RFC 6716 Opus in-band Forward
Error Correction (`LBRR`) across both encoding (`Encoder::set_inband_fec`,
`Encoder::set_packet_loss_perc`), decoding (`Decoder::decode_fec_float` and
`Decoder::decode_fec` consuming the next packet's embedded redundancy), and
packet inspection (`packet::has_lbrr`), verified differentially against
`libopus 1.6.1` across `host`, `asan`, and `wasm32 +simd128`.

Non-goals: Opus 1.5 neural DRED (deep redundancy) or OSCE/LACE/NoLACE neural
features (explicitly dropped from scope per maintainer decision and matching
[kodecs-opus Rattle port](/quest/m2/rattle-port/kodecs-opus.md)'s non-goals);
implementing LBRR on the pre-port handwritten Rust core ahead of
`rattle-port/kodecs-opus.md`.

## Plan

Imported from [#583](https://github.com/moq-dev/kodecs/issues/583).

Settled (2026-12-26, maintainer, `/quest-import` of
[#583](https://github.com/moq-dev/kodecs/issues/583)):

- ✅ Scope this quest strictly to RFC 6716 in-band FEC (`LBRR`) in `m2` gated
  on [Port kodecs-opus range coder, SILK, and CELT to native Rattle](/quest/m2/rattle-port/kodecs-opus.md),
  and drop Opus 1.5 neural DRED from scope (rejected: implementing LBRR in
  handwritten Rust first and porting it again; splitting DRED into a separate
  speculative follow-up issue now; closing `#583`).
- ✅ Expose an enum on `Encoder::set_inband_fec` covering all three libopus
  1.6.1 FEC modes (`0` off, `1` enabled with automatic switch to SILK/Hybrid
  when packet loss is sufficiently high, `2` enabled without necessarily
  switching to SILK for music), alongside additive `Decoder::decode_fec` /
  `Decoder::decode_fec_float` and `packet::has_lbrr` (rejected: boolean
  `set_inband_fec(bool)` hiding mode 2; adding a breaking `fec: bool` flag to
  existing decode calls).

Implementation (on top of the native-Rattle `kodecs-opus` core, preserving
`BSD-3-Clause` libopus notices and `#![total]` / `#![never_panics]` MIR
proofs):

1. **Encoder LBRR controls & SILK/Hybrid trigger rules**:
   - Add a `#[non_exhaustive]` `InbandFec` enum (matching `Application` and
     `Signal` at `kodecs-opus/src/safe/encoder/mod.rs:28-46`) covering all three
     libopus 1.6.1 `OPUS_SET_INBAND_FEC` modes (`0` off, `1` enabled with
     automatic switch to SILK/Hybrid when packet loss is sufficiently high, `2`
     enabled without necessarily switching to SILK for music), exposed via
     `Encoder::set_inband_fec(&mut self, mode: InbandFec)`, plus
     `Encoder::set_packet_loss_perc(&mut self, perc: u8) -> Result<(), Error>`
     (validating `0..=100`, failing loudly with `Error::BadArg` above 100).
   - Wire libopus 1.6.1's `opus_encoder.c` + SILK LBRR trigger rules, mode
     selection adjustments (including mode `1`'s loss-driven switch to SILK and
     mode `2`'s music exception), and LBRR bit allocation (building on the SILK
     LBRR coding path ported from
     `kodecs-opus/src/safe/silk/encoder/mod.rs:299,337,605-687`) so SILK and
     Hybrid speech frames embed LBRR redundancy into the following packet when
     `inband_fec` is active and `packet_loss_perc` + bitrate cross libopus's
     thresholds, and propagate `packet_loss_perc` into CELT's `loss_rate`
     (ported from `kodecs-opus/src/safe/celt/encoder/mod.rs:71,133`, which drives
     intra bias and prefilter gain in CELT-only and Hybrid modes).
2. **Decoder LBRR decode & packet inspection**:
   - Add `packet::has_lbrr(packet: &[u8]) -> Result<bool, Error>` (matching
     `packet::frame_sizes`'s fail-loud contract on malformed packets at
     `kodecs-opus/src/safe/packet.rs:27-30`), inspecting TOC mode (SILK/Hybrid)
     and SILK frame header LBRR flags without decoding audio.
   - Add `Decoder::decode_fec_float(&mut self, next_packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error>`
     and `Decoder::decode_fec(&mut self, next_packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error>`
     (matching `Decoder::decode_float` and `Decoder::decode` at
     `kodecs-opus/src/safe/multistream.rs:147-156`, supporting both single-stream
     and multistream `Mapping`s).
   - Decode embedded SILK LBRR frames instead of discarding them (replacing the
     discard path ported from `kodecs-opus/src/safe/silk/channel.rs:237` and
     `silk/mod.rs:292-330`), falling back cleanly to standard PLC when
     `next_packet` carries no LBRR for the requested loss window (matching
     `libopus 1.6.1`'s `decode_fec = 1` contract on CELT-only or non-LBRR
     packets, including `final_range` and soft-clipping semantics).
3. **Verification**:
   - Prove all `.rt` edits via `snek` on x86-64 Linux.
   - Add differential tests in `kodecs-opus-harness` comparing both LBRR
     encoding (`final_range` + decoded PCM parity across all three `InbandFec`
     modes `0`/`1`/`2`, including CELT-only and Hybrid streams with nonzero
     `packet_loss_perc`) and `decode_fec` / `decode_fec_float` (across SILK,
     Hybrid, CELT fallback, mono/stereo/multistream, 10/20/40/60 ms frames, and
     simulated burst/alternating loss patterns) against C `libopus 1.6.1`.
   - Extend `kodecs-opus` fuzz targets (`opus_decode` / `opus_encode`) to
     exercise `decode_fec` and `inband_fec` / `packet_loss_perc` inputs.
   - Verify `wasm32 +simd128` build/tests, offline `cargo package`,
     `swole bench -p kodecs-opus`, and `nix develop --command just ci`.

## Hosts

- linux - `just ci`, `kodecs-opus-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Port kodecs-opus range coder, SILK, and CELT to native Rattle](/quest/m2/rattle-port/kodecs-opus.md) - ports `kodecs-opus` to native Rattle so LBRR lands once without duplicating work

## Closes

- [#583](https://github.com/moq-dev/kodecs/issues/583)
