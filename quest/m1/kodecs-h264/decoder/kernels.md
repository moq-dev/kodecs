# [M] Kani proves the scalar kernels equal the spec's equations

## Goal

For every input, Kani proves the scalar Rust inverse transforms, deblocking
filter, and sub-pixel interpolation compute exactly what the H.264 spec's
equations give. A differential fuzz, run under sanitizers, checks each SIMD
and assembly kernel against its scalar twin, including at the edges of its
memory contract.

## Plan

- These are small, pure functions over bounded integers, which is where
  Kani finishes quickly. Each harness states its bound. A proof that stops
  finishing gets narrowed openly, never dropped or given a longer timeout.
- The encoder reuses these kernels and adds forward transforms and
  quantization; [encoder speed](/quest/m2/kodecs-h264/speed.md) extends the proofs
  to them.
