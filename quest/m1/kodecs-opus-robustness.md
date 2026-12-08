# [S] Fix kodecs-opus edge-case panics, ent-dump overhead, and final_range checks

## Goal

Close `kodecs-opus`'s edge-case robustness bugs (`f32::INFINITY` energy latch,
debug arithmetic/shift panics in `silk/fixed.rs`, `ent-dump` firing under
`--all-features`), expose `final_range()` and verify RFC 8251 `.bit` final
ranges in `kodecs-opus-harness`, and run full harness suites across both
`Isa::BASELINE` and `Isa::detect()`.

## Plan

Implementation:

- **Robustness fixes**:
  - Run the NaN/non-finite input sanitizer before `compute_frame_energy(pcm)`
    in `kodecs-opus/src/safe/encoder/mod.rs` so `f32::INFINITY` cannot
    permanently latch `self.state.peak_signal_energy` to `+inf` until `reset()`.
  - Audit non-`_ovflw` ops (`smlabb`, `smultt`, `rshift_round`, `div32_varq`,
    `inverse32_varq`) in `kodecs-opus/src/safe/silk/fixed.rs` so hostile
    packets and `i32::MIN`/`0` operands never panic in debug/dev builds
    (`overflow-checks = true`), matching C wrapping/clamping behavior.
  - Stop `just test` (`--all-features`) from activating per-symbol `eprintln!`
    and `Vec<u32>` allocations via `kodecs-opus/ent-dump` (for example, guard
    emission with an env var or move `ent-dump` behind a `cfg` flag rather than
    a Cargo feature enabled by `--all-features`).
- **Verification upgrades in `kodecs-opus-harness`**:
  - Expose `final_range(&self) -> u32` on `Decoder` and `Encoder` (matching
    `OPUS_GET_FINAL_RANGE`) and verify every RFC 8251 `.bit` packet's recorded
    `final_range` in `kodecs-opus-harness/src/vectors.rs`.
  - Add a test/harness toggle to force `Isa::BASELINE` vs `Isa::detect()`, and
    assert bit-exact parity between both across `decode.rs`, `encode.rs`,
    `encode_random.rs`, `random.rs`, and `vectors.rs`.
  - Add differential tests for `f32::INFINITY`, `f32::NEG_INFINITY`, `-0.0`,
    subnormals, and `f32::MAX` encoder inputs against C libopus 1.6.1.
