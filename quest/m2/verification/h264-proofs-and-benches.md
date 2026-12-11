# [L] Expand kodecs-h264 proofs, cross-kernel conformance, and microbenchmarks

## Goal

Extend `kodecs-h264`'s Verus and Kani proofs to cover High-profile transforms,
custom scaling weights, fast-path refinements, and remaining decode modules;
check every available kernel set across conformance; fix guard-page syscall
overhead in `kernels` fuzzing; and add per-kernel `swole` microbenchmarks.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Keep `just ci` fast: run cross-kernel conformance tests and Verus in
  `just ci`, and keep Kani off the merge gate (originally in Nightly; updated
  2026-12-10 in [fix-and-prune-nightly](/quest/m0/fix-and-prune-nightly.md)
  to move Kani into its own path-filtered `push: main` workflow after 120-minute
  unchanged-night runs) (rejected: gating Kani in `just ci`,
  which pulls the Kani toolchain into every merge group; Nightly-only for
  cross-kernel conformance).

Implementation:

- **Kani refinement and High-profile proofs (`kodecs-h264/src/decode/proofs.rs`)**:
  - Add Kani proofs for High-profile `transform::scale8x8` and `add8x8`,
    non-flat scaling matrix weights `1..=255` (where overflow headroom shrinks),
    weighted prediction (`weight1`, `weight2`, `dist_scale`), `intra` modes,
    and encoder math (`forward4x4`, `quant4x4`, `satd4x4`, `hadamard4x4`).
  - Add refinement harnesses proving fast paths equal their spec-proved scalar
    oracles (e.g. buffered `BitReader`, CAVLC LUTs, portable/lane-vectorized
    luma MC, padded chroma fast path, lane-vectorized deblocking).
  - Add a fast Kani recipe (`just kani-fast` or harness filter) alongside the
    full post-merge `just kani` workflow so developers can run single-function
    equivalence proofs in seconds without waiting for the 144 per-QP scaling
    harnesses.
- **Verus expansion (`kodecs-h264/verify/`)**:
  - Bring excluded decode/syntax modules under Verus (`decode/cabac.rs`,
    `decode/unescape.rs`, `decode/slice/inter.rs` chroma bounds,
    `decode/deblock.rs`, `decode/intra.rs`, `decode/transform.rs`,
    `syntax/write.rs`, `encode/cavlc.rs`), keeping `just verify` fast in
    `just ci`.
- **Cross-kernel conformance & `kernels` fuzzer throughput**:
  - Expose a test-only `mc::Set` selector on `Decoder` so conformance tests
    exercise every `mc::Set` variant supported on the host (`Scalar`,
    `Intrinsics`, `Asm`, plus any portable set added by
    [H.264 decoder speed](/quest/m1/kodecs-h264/decoder/speed.md)) and assert
    bit-exact equality instead of testing only `Kernels::detect()`.
  - Reuse guard-page mappings inside `Guarded` in
    `kodecs-h264/fuzz/fuzz_targets/kernels.rs` when the buffer size fits,
    avoiding 3x `munmap`/`sysconf`/`mmap`/`mprotect` syscalls per fuzz
    iteration.
- **Per-kernel `swole` microbenchmarks**:
  - Add `kodecs-h264/benches/` microbenchmarks for `BitReader`, `cavlc`,
    `cabac`, `mc` (all widths + chroma across sets), `transform` (4x4 & 8x8),
    `deblock`, `intra`, `Plane::extend`, and encoder `satd4x4`/`forward4x4`/
    `quant4x4`.

## Related

- [H.264 decoder speed](/quest/m1/kodecs-h264/decoder/speed.md) - consumes these proofs and microbenchmarks
- [H.264 encoder speed](/quest/m2/kodecs-h264/speed.md) - consumes the encoder proofs and microbenchmarks
