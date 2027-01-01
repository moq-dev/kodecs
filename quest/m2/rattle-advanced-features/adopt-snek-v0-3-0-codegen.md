# [M] Adopt snek-v0.3.0's per-function AVX2, SIMD shifts and borrowed values

## Goal

Use what `snek-v0.3.0` makes possible: smaller `x86_64` binaries from
per-function AVX2, and deleted workarounds in `kodecs-yuv` and `kodecs-h265`.
Output stays bit-exact, and no codec gets slower.

Non-goals: the pin bump itself and the workarounds that fail to build on it
(owned by
[bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#980](https://github.com/moq-dev/kodecs/issues/980)): ✅ split from the pin
bump, because these change benchmarked hot paths and API shells and the bump
does not need them (rejected: keeping them in the bump).

1. **Per-function AVX2 and SSSE3/SSE4.1 lowering (`kixel-ai/snek` `a42d37caae`)**:
   configure `avx2-roots` in `kodecs-h264/snek.toml` so `mir2rs` clones only
   SIMD kernels instead of duplicating CABAC, CAVLC, and syntax parsing. Ratchet
   `scripts/size-budgets.json` back down on both `x86_64` and `aarch64`,
   reversing the `x86_64` ceiling bump of `#899`. Verify that SIMD parity tests
   and sizes do not regress in `kodecs-aac`, `kodecs-aec`, `kodecs-yuv`, and
   `rattle/rbsp`. Re-evaluate per-function AVX2 on `kodecs-opus`'s four
   lane-vectorized kernels, against the size and `celt-10ms` baselines in
   [#848](https://github.com/moq-dev/kodecs/pull/848)'s `## Validation`, with
   any forced-dispatch test in its own test binary.
2. **Uniform SIMD shifts (`kixel-ai/snek` `2b6f03a385`)**: delete the
   `u16x16 -> u32x8` bitcast-shift-mask workaround in
   `kodecs-yuv/src/color.rt:77-86` (`lower` and `stack`). Verify native and
   `wasm32 +simd128` speed and accuracy.
3. **Borrowed `Value` structs (`kixel-ai/snek#639`)**: delete the duplicate Rust
   versions of `Sps::visible_rectangle`, `Sps::max_dpb_size`,
   `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` in
   `kodecs-h265/src/parser.rs:365-466`, and the `Description` clones in
   `kodecs-webrtc/src/sdp.rs`, which copy the ICE password for the boundary
   only. Keep the public signatures.
4. **Verification**: run `just rattle-prove` on Linux, `just ci`,
   `just rattle-package`, and `just bench origin/main` for H.264, Opus, and YUV.
   Record speed and size before and after.

## Hosts

- linux - refresh `mir/` records and run the gates.
- x86_64 - measure AVX2 speed and size.

## Required

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - pins the release with these features

## Related

- [kixel-ai/snek#639](https://github.com/kixel-ai/snek/pull/639) - lends `Value` structs by reference
