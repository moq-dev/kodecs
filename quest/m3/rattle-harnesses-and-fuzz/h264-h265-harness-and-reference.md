# [M] Rewrite kodecs-h264-harness and kodecs-h264-reference into native Rattle conformance and reference suites

## Goal

Replace `kodecs-h264-harness` (3,143 LOC: 99/99 ITU-T H.264.1 conformance,
clip decoding, PSNR/SSIM metrics, zip/deflate fixture reader, `swole` decode/
encode benches) and `kodecs-h264-reference` (4,813 LOC: OpenH264 `dlopen`,
FFmpeg `libavcodec`, x264, `libvmaf`, and 136/136 ITU-T H.265.1 MD5
conformance + `kodecs-h265/src/decode/{scalar,mc/check,test/encoder}.rs`
oracles) with native Rattle `#[test]` and `swole` benchmark crates linking C
reference codecs via `[foreign]`, deleting `bindgen` and all Rust code from
both crates.

Non-goals: dropping any conformance stream (99/99 H.264.1, 136/136 H.265.1),
reference differential check (OpenH264/FFmpeg/x264), or `just compression`
libvmaf scoring; dropping `BENCHMARKS.md` generation.

## Plan

1. **Port `kodecs-h264-harness` to native Rattle**:
   - Port conformance stream loading (using native Rattle or `[foreign]`
     zlib/zip), `split`, `scope`, `metrics` (PSNR/SSIM), `encode`, `source`,
     `clip`, and pure decode/encode `swole` benchmarks into `.rt`.
2. **Port `kodecs-h264-reference` and H.265 scalar oracles to native Rattle**:
   - Replace `bindgen` + Rust FFI for OpenH264 (`dlopen`), FFmpeg `libavcodec`,
     `libx264`, and `libvmaf` with thin C shims + Rattle `[foreign]` contracts,
     and port `lineup`, `h265`, `h265_decode`, and `kodecs-h265`'s scalar
     reference tests into `.rt`.
   - Update `flake.nix` (`devShells.reference`, dropping `bindgenHook` once no
     Rust crate uses `bindgen`), `just/gate.just`, `just/nightly.just`, and
     `quest.toml`.
3. **Verification**:
   - Run `just reference` (99/99 H.264.1, 136/136 H.265.1 MD5, OpenH264/FFmpeg/
     x264 parity against **both** `mir2llvm` and shipped `mir2rs` generated
     Rust including SSE2/AVX2/NEON/`wasm32 +simd128` scalar-vs-SIMD, 32-bit,
     and Miri), `just compression`, `just bench`, and `just ci`.

## Hosts

- linux - run `just reference`, `just compression`, `just bench`, Miri, and `just ci`.

## Required

- [kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md) - moves H.264 decoder into `.rt`
- [kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md) - completes moving H.264 encoder (including multi-threaded `rows.rs` used by `encode` benches and `just compression`) into `.rt`
- [kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md) - moves H.265 decoder into `.rt`

## Waiting

- kixel-ai/snek: [kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935) (dual-backend `mir2llvm` + `mir2rs` `#[test]`/Miri/SIMD parity runner with `[foreign]` C libraries and `snek bench --swole`) and [kixel-ai/snek#869](https://github.com/kixel-ai/snek/issues/869) (hosted `[foreign]` linking) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 935 869 -R kixel-ai/snek --json state` and `snek.toml`
