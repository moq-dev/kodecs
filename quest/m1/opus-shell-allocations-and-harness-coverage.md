# [S] Clean up kodecs-opus shell allocations and close harness WASM/fuzz/differential gaps

## Goal

Remove steady-state lazy `Vec<f32>` reallocation and late input validation in
`kodecs-opus`'s `Encoder::encode` (`safe/encoder.rs:172-182`), replace
infallible `Vec::clone` in `Decoder::new` (`safe/decoder.rs:125`) with fallible
allocation, and close `kodecs-opus-harness`'s WASM parity, fuzzing, and
libopus 1.6.1 differential-test gaps (specifically testing Hybrid/SILK
redundancy overrun and `opus_can_switch` transitions against libopus 1.6.1,
changing `encoder.rt` only if a differential test actually diverges).

Non-goals: enabling `avx2 = true` or adding AVX2 parity tests on `kodecs-opus`
(reverted in `#848` and deferred to
[bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)
per [rattle-advanced-features](/quest/m2/rattle-advanced-features/README.md));
certifying `Box` under `no_more` (tracked in
[opus-box-no-more](/quest/m2/rattle-advanced-features/opus-box-no-more.md));
changing `kodecs-opus` public semver or diverging from bit-exact libopus 1.6.1
parity.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt + review round 1):

- ✅ Focus this quest on verified shell-allocation cleanup and harness
  coverage (`kodecs-opus-harness` WASM parity, fuzzing, and libopus 1.6.1
  differential tests for Hybrid/SILK redundancy overrun and `opus_can_switch`),
  editing `encoder.rt` only if a libopus 1.6.1 differential test fails first,
  and leaving AVX2 parity to `bump-snek-v0-3-0` (rejected: re-enabling
  crate-wide `avx2 = true`; editing `encoder.rt`'s deliberate libopus-parity
  overrun/switch paths without a failing libopus 1.6.1 differential test).

1. **Eliminate steady-state allocation in `Encoder::encode` and infallible clone in `Decoder::new`**:
   - Pre-allocate (or validate `pcm.len()` before converting / convert in
     place) `self.input` in `kodecs-opus/src/safe/encoder.rs:172-182` so
     steady-state `encode(&[i16])` never reallocates and invalid lengths fail
     before touching buffers.
   - Replace infallible `mapping.table.clone()` in
     `kodecs-opus/src/safe/decoder.rs:125` with fallible `try_reserve_exact`.
   - Leave `safe/packet.rs:36`'s public signature unchanged unless an
     allocation-free improvement is semver-compatible.
2. **Add libopus 1.6.1 differential tests for Hybrid/SILK redundancy overrun and `opus_can_switch`**:
   - Add targeted differential tests in `kodecs-opus-harness` exercising
     Hybrid/SILK frames where SILK approaches or overruns `room` with
     redundancy enabled, and low-bitrate `switch_ready` frames where
     `redundancy_size` returns `0` (`opus/encoder.rt:902-922, 942-966,
     1245-1280`).
   - Only modify `kodecs-opus/src/opus/encoder.rt` if a differential test
     demonstrates a bit-for-bit mismatch against C libopus 1.6.1 (keeping
     100% libopus 1.6.1 parity).
3. **Close `kodecs-opus-harness` WASM parity and fuzzing gaps**:
   - Expand `kodecs-opus-harness/examples/parity.rs` to cover multistream
     `Mapping`, `decode_fec`/`decode_fec_float`, and `Gain::from_db` on wasm32.
   - Expand `kodecs-opus-harness/src/fuzz.rs` to fuzz `±Inf`, multiple `NaN`s,
     unaligned `pcm` lengths, single-stream FEC with `room < duration`, and
     `packet::frame_sizes`/`has_lbrr`/`samples_per_frame`.
4. **Verification**:
   - If `encoder.rt` changes, run `just rattle-prove` on Linux and commit
     refreshed `kodecs-opus/mir/` records.
   - Run before/after `swole` Opus speed checks (`kodecs-opus` /
     `kodecs-opus-harness`) per `AGENTS.md`, plus `nix develop --command just
     ci`, `just semver kodecs-opus`, and `just rattle-package kodecs-opus`.

## Hosts

- linux - run `just ci`, `just semver`, `just rattle-package` (and `just rattle-prove` if `.rt` changes).

## Related

- [opus-box-no-more](/quest/m2/rattle-advanced-features/opus-box-no-more.md) - Opus `no_more` certification over `Box`
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - re-evaluates per-function AVX2 and AVX2 parity for `kodecs-opus`
