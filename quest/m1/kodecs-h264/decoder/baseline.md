# [L] Decode Constrained Baseline

## Goal

kodecs-h264 decodes Constrained Baseline streams: CAVLC, I and P slices, intra and
inter prediction, deblocking, and reference picture management (sliding
window and memory management commands). Every Constrained Baseline
conformance stream matches bit for bit. Verus proves the parsers and
reference picture management bound work and allocation by the level limits on
any input, and that every kernel call meets its contract. The differential
fuzz runs clean.

## Plan

- Reference picture management is where proofs get hardest: commands can
  name pictures that don't exist, and lists can be reordered to indices
  past the end. Error on both; don't conceal.
- A resolution change mid-stream reallocates through the same proven
  sizing as the first parameter set.
- Land the CPU-feature dispatch here: a table of kernel function pointers
  chosen once at startup, with a scalar twin for every entry and a test
  comparing each SIMD version against it. Scalar kernels are enough to pass
  conformance; [speed](/quest/m1/kodecs-h264/decoder/speed.md) adds the fast ones.
- Follow the architecture in the [decoder epic's](/quest/m1/kodecs-h264/decoder/README.md)
  Plan, and its spike verdict.
- Wire the decoder into the harness: implement `kodecs-h264-harness`'s `Decoder`
  trait, and add a conformance test to `kodecs-h264-harness/tests/conformance.rs`,
  which `just test` runs, listing exactly the streams kodecs-h264 does not decode yet
  (those needing Main and High). Since that crate must not depend on OpenH264 or
  FFmpeg, add the bench beside OpenH264's and FFmpeg's in `kodecs-h264-reference`, and
  make kodecs-h264 the `differential` fuzz target's candidate there in OpenH264's
  place, then add `differential` to the nightly Fuzz workflow's matrix. With OpenH264
  as the candidate the target fails on about one in twenty mutated inputs, on
  OpenH264's own differences from FFmpeg, so it stays out of the nightly run until
  then.
- Luma motion compensation starts from `kodecs-h264-spike/`'s `mc` module:
  the written kernel contract, the Verus-proven `predict` with edge
  emulation, and the scalar, intrinsics, and `global_asm!` kernels with the
  tests comparing them. Move it and its proofs in, converting the proofs from
  `verus! {}` blocks to the erased proof attributes
  the [syntax module](/kodecs-h264/src/syntax) uses, so kodecs-h264 gains no
  `vstd` dependency. Then delete the spike crate and drop it from
  `just verify`, which keeps verifying kodecs-h264.
