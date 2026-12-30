# [M] Implement proven Rattle HEVC deblocking, SAO, public Decoder API, and ITU-T H.265.1 conformance

## Goal

Complete `kodecs-h265`'s clean-room native-Rattle software decoder by adding
proven `.rt` HEVC deblocking (8.7.2) and Sample Adaptive Offset / SAO (8.7.3)
loop filters, exposing a clean misuse-proof public `Decoder` API matching
`kodecs-h264`'s conventions (`decode_access_unit`, `next_picture`, `flush`,
typed `Error::Unsupported`, `RefUnwindSafe`), wiring `wasm32 +simd128` size
probes and differential fuzzing against FFmpeg, and passing the in-scope
progressive 8-bit 4:2:0 Main-profile ITU-T H.265.1 conformance suite
bit-for-bit.

Non-goals: Main 10 / 4:2:2 / 4:4:4 / interlaced / RExt decoding (fail loudly
with `Error::Unsupported`); software HEVC encoding.

## Plan

1. **Proven Rattle HEVC deblocking filter (8.7.2) and SAO (8.7.3)**:
   - Implement `#![total]` / `#![never_panics]` / `no_more` `.rt` kernels for
     8x8 boundary-strength derivation (respecting slice/tile boundary filter
     flags, PCM/transquant-bypass protection, beta/tc QP tables), strong vs
     normal luma filtering and chroma filtering, and SAO band-offset /
     edge-offset (4 directional classes) filtering.
   - Vectorize hot filter loops with Rattle `std::simd` and verify AVX2, SSE2,
     NEON, and `wasm32 +simd128` bit-for-bit against scalar twins.
2. **Public `Decoder` API and trust-boundary docs**:
   - Wire CABAC/CTU syntax, transforms/intra, inter MC/MVP, deblocking, SAO,
     and `Dpb<Arc<Picture>>` into a clean, misuse-proof `kodecs_h265::Decoder`
     behind `feature = "decode"`, keeping the thin Rust shell under
     `#[forbid(unsafe_code)]`, preserving `RefUnwindSafe`, keeping internal CTU
     AST types private/hidden while exposing only the stable `Decoder` surface,
     and rejecting out-of-scope streams loudly with typed errors.
   - Update `README.md` (removing the "no software H.265 decoder" caveat),
     `llms.txt`, and `kodecs-h265`'s `README.md` with exact Rattle MIR vs
     tested-only trust-boundary docs and runnable roundtrip/decode examples.
3. **Conformance, differential fuzzing, WASM parity, and benchmarks**:
   - Pin the in-scope progressive 8-bit 4:2:0 Main-profile ITU-T H.265.1
     conformance streams in `inputs/h265-conformance.txt` and verify 100%
     bit-exact YUV match against reference checksums and FFmpeg in `just test`
     and `just reference`, retiring the temporary intra-only comparison
     harness `kodecs-h264-reference/src/h265_intra.rs` (and `tests/h265_intra.rs`)
     once full end-to-end I/P/B conformance covers every stream it tested.
   - Add libFuzzer differential decode targets (`h265_decode_differential`
     comparing `kodecs-h265::Decoder` with FFmpeg, plus `h265_decode` fuzzing
     crash/panic/budget resilience) and `wasm32 +simd128` parity +
     `scripts/bench-size.sh` probe + `swole` decode benchmarks vs FFmpeg.
   - Run `just rattle-prove`, commit `mir/` records, and verify
     `nix develop --command just ci`, `just reference`, and
     `just rattle-package` on Linux.

## Hosts

- linux - run `just rattle-prove`, ITU-T H.265.1 conformance, `just reference`, `just ci`, and `just rattle-package`.

## Required

- [transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md) - supplies HEVC inverse transforms and 35-mode intra prediction
- [inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md) - supplies HEVC inter MC, AMVP/merge, and DPB integration

## Related

- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md)
