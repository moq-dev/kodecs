# [M] Port kodecs-h264 encoder macroblock analysis, inter ME, and High 8x8 search into Rattle

## Goal

Move `kodecs-h264`'s macroblock analysis, motion-estimation heuristics, and
single-threaded frame-encoding loop (`encode/macroblock.rs` 901 LOC,
`encode/macroblock/inter.rs` 663 LOC, `encode/macroblock/high.rs` 308 LOC, and
the single-threaded frame loop of `encode/mod.rs`) into `kodecs-h264`'s proven
native Rattle core (`#![total]`, `#![never_panics]`, `specs/Allows.antt`, zero
`unsafe` in `.rt`), revisiting the earlier `examples/zlib` split so the entire
single-threaded H.264 encoder runs in native Rattle with zero per-macroblock
FFI hops, bit-exact reconstruction parity, and no speed or BD-rate regression.

Non-goals: porting multi-threaded wavefront row scheduling (`encode/rows.rs`,
owned by
[kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md));
adding B-frame encoding or lookahead (`VISION.md` real-time-only guardrail);
or regressing `BENCHMARKS.md` encode speed or `just compression` BD-rate.

## Plan

1. **Port intra/inter/8x8 macroblock search into `kodecs-h264/src/encode_*.rt`**:
   - Port `encode/macroblock.rs` (I4x4/I16x16/chroma SATD mode search,
     adaptive-quant activity caching, residual transform/quant/reconstruct) into
     `.rt`, calling the existing proven Rattle prediction, transform, and
     quantization kernels directly inside `.rt` (eliminating per-macroblock
     Rust↔Rattle FFI hops).
   - Port `encode/macroblock/inter.rs` (16x16, 16x8, 8x16, 8x8 sub-partition
     motion search, multi-ref candidate evaluation, CABAC `ref_idx` pricing,
     skip check, MV bounds clamping) into `.rt`, proving MV bounds, reference
     indices, and buffer access safety statically.
   - Port `encode/macroblock/high.rs` (Intra 8x8 prediction and inter 4x4 vs
     8x8 RDO transform selection) into `.rt`.
   - Port the single-threaded frame-encoding loop (`encode/mod.rs:893-945`)
     into `.rt` alongside `Coder`, so single-threaded encoding runs end-to-end
     inside Rattle with zero per-macroblock FFI crossings (leaving only
     `encode/rows.rs` multi-threaded dispatch for
     [kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md)).
2. **Optimize `Simd` cost kernels & `avx2-roots`**:
   - Ensure SATD/SSE/SAD hot loops use portable Rattle `std::simd` (and adopt
     `codec-simd-mir-ops` once [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728)
     lands) and register hot encoder analysis roots in `kodecs-h264/snek.toml`
     `avx2-roots` while watching native and `wasm32` size budgets.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Record before/after `just bench origin/main` (1/2/4/8 threads,
     Baseline/Main/High/multi-ref) and `just compression` (all 6 sources) in PR
     `## Validation`; file a grounded `kixel-ai/snek` issue if any residual
     `mir2rs` codegen gap prevents parity.
   - Run `nix develop --command just ci`, `just reference`,
     `just miri kodecs-h264`, `just semver kodecs-h264`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just compression`, `just reference`, `just ci`, `just miri kodecs-h264`, and `just rattle-package kodecs-h264`.
- x86_64 - verify x86-64 AVX2 encode speed and compression parity.

## Required

- [h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md) - settles multi-ref SATD/CABAC pricing and High/AQ behavior before porting `macroblock/*.rs`
- [kodecs-h264-encoder-rc-and-frame](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rc-and-frame.md) - puts frame/entropy/halves primitives in `.rt` so macroblock analysis runs with zero Rust↔Rattle hops

## Related

- [h264-encode-multicore-scaling](/quest/m2/physics-limits/h264-encode-multicore-scaling.md) - also optimizes `encode/macroblock/high.rs` and `encode/mod.rs`
- [kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md) - ports `encode/rows.rs` once `mir2rs` supports `std::thread`
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` `noalias`/`inbounds` and hardware SIMD lowering for `codec-simd-mir-ops`
