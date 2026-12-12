# [S] Fix kodecs-opus edge-case panics, remove dead features, and check final_range

## Goal

Close `kodecs-opus`'s edge-case robustness bugs (`f32::INFINITY` energy latch,
debug arithmetic/shift panics in `silk/fixed.rs`), delete the unused `ent-dump`
(and optional `hex` dependency) and `unstable` Cargo features, expose
`final_range()` and verify RFC 8251 `.bit` final ranges in
`kodecs-opus-harness`, and run full harness suites across both `Isa::BASELINE`
and `Isa::detect()`.

## Plan

Settled (2026-12-10, `/quest-plan` scope audit):

- ✅ Delete `ent-dump` (`dep:hex`) and `unstable` from `kodecs-opus` outright
  as a 0.x cleanup rather than keeping `ent-dump` behind an env var or cfg flag
  (rejected: keeping `ent-dump` and `unstable`). Neither feature has a consumer
  and `ent-dump` previously caused `--all-features` overhead.

Implementation:

- **Robustness fixes**:
  - Skip updating `self.state.peak_signal_energy` in
    `kodecs-opus/src/safe/encoder/mod.rs` when `compute_frame_energy(pcm)` is
    non-finite, preventing any non-finite frame energy (whether from
    `f32::INFINITY` / `f32::NEG_INFINITY` or from finite samples whose squared
    `f32` sum overflows, such as `f32::MAX`) from latching activity/DTX
    detection permanently until `reset()`, without altering behavior on finite
    frames whose energy stays finite. Document this as a deliberate departure
    from C libopus 1.6.1 in both `kodecs-opus/README.md` and
    `kodecs-opus-harness/README.md` (alongside the mono-latch departure, to
    propose upstream), and scope the differential test expectations accordingly.
  - Audit non-`_ovflw` ops (`smlabb`, `smultt`, `rshift_round`, `div32_varq`,
    `inverse32_varq`) in `kodecs-opus/src/safe/silk/fixed.rs` so hostile
    packets and `i32::MIN`/`0` operands never panic in debug/dev builds
    (`overflow-checks = true`), matching C wrapping/clamping behavior.
  - Delete the `ent-dump` feature (including its `#[cfg(feature = "ent-dump")]`
    blocks in `range/encoder.rs`, `encoder/analysis.rs`, and
    `celt/encoder/mod.rs`, optional `hex` dependency, and `README.md` note) and
    the legacy no-op `unstable` feature from `kodecs-opus/Cargo.toml`.
- **Verification upgrades in `kodecs-opus-harness`**:
  - Expose `final_range(&self) -> u32` on `Decoder` and `Encoder` (matching
    `OPUS_GET_FINAL_RANGE`) and verify every RFC 8251 `.bit` packet's recorded
    `final_range` in `kodecs-opus-harness/src/vectors.rs`.
  - Add a test/harness toggle to force `Isa::BASELINE` vs `Isa::detect()`,
    checking the scalar tier (`Isa::BASELINE`) bit for bit against C
    `Build::Scalar` across `decode.rs`, `encode.rs`, `encode_random.rs`,
    `random.rs`, and `vectors.rs`, and checking `Isa::detect()` against
    `Isa::BASELINE` for today's bit-exact AVX2 kernels (which
    [kodecs-opus-simd-oracle.md](/quest/m1/kodecs-opus-simd-oracle.md) then
    transitions to the tolerance tier once non-bit-exact FMA/reassociated SIMD
    kernels are added).
  - Add differential tests for `-0.0` and subnormals (matching C 1.6.1 bit for
    bit), plus `f32::INFINITY`, `f32::NEG_INFINITY`, and finite energy-overflow
    frames such as `f32::MAX` (verifying the documented non-latching DTX and
    activity recovery behavior; because `peak_signal_energy` also feeds SILK's
    VAD via `activity` even with DTX off, output after a non-finite-energy
    frame follows the documented departure, and any C bit-exact check for those
    streams is limited to CELT-only encoding with DTX off).
