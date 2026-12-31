# [S] Shrink kodecs-aac CoreDecoder into Rattle, add Decoder::reset, and verify ADTS CRCs

## Goal

Move `kodecs-aac`'s `CoreDecoder` channel routing, double-buffered HE-AAC
staging, SBR/PS dispatch (`span == 1` sentinel protocol), and `render()` loop
(`kodecs-aac/src/decoder.rs:24-210`) into its zero-alloc native Rattle core,
add `Decoder::reset()` and `AdtsDecoder::reset()` (matching `Encoder::reset()`
and `kodecs-opus::Decoder::reset()`), convert constructor allocations to
fallible where appropriate, and verify ADTS CRC-16 checksums instead of
skipping them (`adts.rt:49-56`, `frame.rt:196-205`).

Non-goals: weakening `kodecs-aac/specs/Allows.antt` (`("", no_more)`) or
breaking `kodecs-aac` public semver.

## Plan

1. **Port `CoreDecoder` orchestration into `kodecs-aac/src/*.rt`**:
   - Move channel routing, SBR/PS dispatch, double-buffered state rollback on
     error, and `render()` into `.rt` under `("", no_more)`, eliminating the
     per-frame `ext.work.clone_from(&ext.saved)` shell staging where Rattle
     handles rollback directly.
   - Keep `kodecs-aac/src/decoder.rs` as a thin `#[forbid(unsafe_code)]`
     wrapper.
2. **Add `reset()` and verify ADTS CRCs**:
   - Add `Decoder::reset(&mut self)` and `AdtsDecoder::reset(&mut self)` so
     callers can seek/recover without reallocating.
   - Verify ADTS CRC-16 in `adts.rt` / `frame.rt` when `protection_absent == 0`
     (matching `sbr.rt:312-323`'s CRC-10 verification), adding unit tests with
     valid and corrupted CRC-protected ADTS frames.
   - Ensure `Encode::encode_planar`/`encode_interleaved` (`encode.rt:496-527`)
     cannot mutate voice history before `bits.finish()` succeeds.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-aac/mir/`
     records.
   - Run before/after `swole` AAC decode/encode speed checks
     (`kodecs-aac-harness`) per `AGENTS.md`, plus `nix develop --command just
     ci`, `just semver kodecs-aac`, and `just rattle-package kodecs-aac`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, and `just rattle-package`.

## Related

- [aac-encoder-scalefactor-7-1-and-sbr-rates](/quest/m1/aac-encoder-scalefactor-7-1-and-sbr-rates.md) - `m1` AAC correctness fixes and expanded fuzzing
