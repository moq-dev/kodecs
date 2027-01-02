# [M] Vectorize kodecs-aac HE-AAC/filterbank/encoder kernels, buffer Huffman reads, and evaluate avx2 leaves

## Goal

Close `kodecs-aac`'s scalar hot-path gaps by evaluating and adopting
`avx2 = "leaves"` + explicit kernel roots (closing
[#1058](https://github.com/moq-dev/kodecs/issues/1058), cutting ~88 KB of
native binary bloat while keeping dispatch out of inner loops), register-
buffering `huffman.rt` bit reads, widening `fft.rt` from `f32x4` + scalar
transpose to `f32x8` + SIMD transpose, and vectorizing SBR (`hf.rt`), PS
(`hybrid.rt`), filterbank windowing/overlap-add (`filterbank.rt`), and encoder
psychoacoustics/quantization (`masking.rt`, `quantize.rt`) against the existing
LC/HE-AAC/PS benchmarks, FFmpeg, and hardware SIMD ceilings.

Non-goals: relaxing reference PCM / `f64` transform / FFmpeg conformance bounds
in `kodecs-aac-harness`; introducing `unsafe` in `.rt`; or regressing `wasm32
+simd128` parity or size budgets.

## Plan

1. **Profile existing LC, HE-AAC (SBR), HE-AACv2 (PS), and encode benchmarks (`kodecs-aac-harness/benches/{decode,encode}.rs`)**:
   - Profile the existing `decode`, `he_decode` (args `0` SBR, `20`/`34` PS),
     `envelope_and_hf`, `ps_filters`, and `encode` targets with `swole sim` /
     `swole inspect` on x86-64 Linux and compare cycles/sample against FFmpeg.
2. **Evaluate and adopt `avx2 = "leaves"` + explicit roots (`#1058`, `kodecs-aac/snek.toml:7`)**:
   - Replace crate-wide `avx2 = true` (which duplicates all 44 exports,
     costing ~88 KB on native x86-64) with `avx2 = "leaves"` and targeted hot
     entry roots (`decoder::decode`, `encode::encode`, `filterbank::synthesize`,
     `filterbank::analyze`, `qmf::split`, `qmf::join`, `qmf::upsample`,
     `hf::reconstruct`, `hybrid::stereo_bands`) so AVX2 dispatch stays outside
     audio kernel loops.
   - Verify SSE2 and AVX2 conformance, compare decode/encode speed and native
     size probes against `avx2 = true`, and tighten `scripts/size-budgets.json`
     if the tradeoff holds.
3. **Eliminate verified scalar bottlenecks in `kodecs-aac/src/*.rt`**:
   - **`huffman.rt:13-18, 108-158`**: replace per-codeword `ahead(data,
     position)` unaligned `u64` loads + `from_be_bytes` in `quads()` and
     `pairs()` with a 64-bit register bit-buffer refilled once every 32–56 bits.
   - **`fft.rt:111-128`**: widen `f32x4` passes and scalar `store_turned`
     transposes to `f32x8` with SIMD transpose.
   - **`hf.rt:16-35` (SBR) & `hybrid.rt` (PS)**: remove per-op scalar
     `sample(real(a) op real(b))` wrapper overhead in complex MACs and
     vectorize `predict`, `generate`, and `stereo_bands` over subband lanes.
   - **`filterbank.rt`, `tns.rt`, `masking.rt`, `quantize.rt`**: vectorize
     windowing/overlap-add, spectral masking, and quantization loops where
     profiling shows material share of frame time.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-aac/mir/`
     records.
   - Record ≥5 alternating gated A/B trials across `decode`, `he_decode`,
     `envelope_and_hf`, `ps_filters`, and `encode` (native x86-64/ARM64 +
     `wasm32 +simd128`) and `scripts/bench-size.sh` native/WASM sizes in PR
     `## Validation`.
   - Run `nix develop --command just ci` (including x86-64 `mir2rs_test_sets`
     SSE2 parity) and `just rattle-package kodecs-aac`.

## Hosts

- linux - run `just rattle-prove`, `swole sim`/`swole bench`, `scripts/bench-size.sh`, `just ci`, and `just rattle-package kodecs-aac`.
- x86_64 - evaluate `#1058` `avx2 = "leaves"` speed/size deltas and SSE2/AVX2 parity.

## Closes

- [#1058](https://github.com/moq-dev/kodecs/issues/1058)

## Related

- [rbsp-bitstream-and-cabac-physics](/quest/m2/physics-limits/rbsp-bitstream-and-cabac-physics.md) - shared `rattle/rbsp` bit-reader architecture
