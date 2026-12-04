# [L] Profile kodecs-opus and add Verus-proven SIMD kernels where measured

## Goal

`kodecs-opus` (decode and encode) is profiled against SIMD-enabled C libopus
1.6.1 on `kodecs-opus-harness`'s swole benchmarks, and any hot DSP kernels
where SIMD delivers a meaningful speedup live in isolated kernel modules whose
`unsafe` wrappers have Verus-proven memory contracts and match their safe
scalar Rust twins bit for bit. All codec logic outside those kernel modules
stays under `#![forbid(unsafe_code)]`, and `kodecs-opus-harness`'s bit-exact
checks against scalar C libopus 1.6.1 stay green on every CPU.

## Plan

- Per the 2026-12-01 opus-safe decision (maintainer, /quest-plan; the
  finished `quest/m1/opus-safe/README.md` in git history), measure first before adding any `unsafe` code: compare the finished safe
  scalar 1.6.1 port against a SIMD-enabled C libopus 1.6.1 build on decode
  (SILK, hybrid, CELT, 5.1 surround) and encode (SILK, hybrid, CELT).
- If scalar safe Rust is already fast enough (or auto-vectorizes cleanly with
  minor safe loop restructuring), finish with safe optimizations and add no
  `unsafe` at all.
- Where profiling justifies explicit SIMD (for example, SILK inner products,
  LPC/LTP loops, or CELT pitch/MDCT kernels), follow
  [kodecs-h264's kernel pattern](/quest/m1/kodecs-h264/README.md):
  - Isolate `unsafe` strictly inside small dedicated kernel modules with
    runtime CPU dispatch (x86_64 AVX2/SSE, arm64 NEON), keeping every codec
    module under `#![forbid(unsafe_code)]`.
  - Prove every `unsafe` wrapper's memory contract (slice lengths, strides,
    alignment) with Verus so call sites cannot violate safety.
  - Keep the safe scalar Rust implementation as the twin and fallback, and
    require SIMD kernels to match their scalar twin bit for bit so
    `kodecs-opus-harness`'s `tests/decode.rs`, `tests/encode.rs`, RFC 8251
    vector checks, and `opus_decode` fuzz target remain bit-exact on every CPU
    architecture.
  - If profiling shows a major win that requires a float SIMD kernel that
    reorders sums and cannot be bit-exact, stop and ask the maintainer as a
    decision before relaxing the epic's bit-exact bar (pinning bit-exact
    harness and fuzz checks to the scalar path and adding a separate
    tolerance-checked SIMD test).
- Report before/after swole instruction counts and wall-clock benchmarks on
  every stream in the PR body.

Public API: none. Wire: none.
