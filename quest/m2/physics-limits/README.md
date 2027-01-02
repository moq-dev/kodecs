# Push hot paths and hardware pipelines to the limits of physics

## Goal

Close the structural performance gaps across `kodecs`'s shared bitstream core,
software codecs, DSP kernels, zero-copy container/protocol hot paths, and
platform hardware pipelines by computing explicit hardware ceilings (DRAM/L2
bandwidth in GB/s, SIMD ALU cycles per pixel/sample/bin, Amdahl multi-core
scaling, and GPU async pipeline depth), eliminating crutches (scalar fallback
cliffs, serial locks, per-frame thread spawns, per-frame synchronous GPU
drains, polling sleep loops, and redundant copies/clones), and iterating on
measured profiles until near the hardware limit.

Non-goals: relaxing bit-exact conformance or spec bounds; adding hand-written
`unsafe` SIMD inside `.rt` cores; adding B-frame encoding or multi-frame
lookahead (`VISION.md` real-time guardrail); optimizing cold setup/error paths
beyond keeping them simple and fail-closed; or introducing speculative caching
layers to hide slow inner loops.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` root-causes & physics-limits audit):

- ✅ **Create a dedicated `m2/physics-limits/` epic of parallel, crate-scoped
  `[S]`/`[M]` quests grounded in verified source bottlenecks and hardware
  ceilings** (rejected: leaving `kodecs` at "first working result" / pre-port
  parity while trailing FFmpeg, DRAM bandwidth, 8-core Amdahl ceilings, and
  async GPU throughput; bundling cross-OS hardware drivers into a single
  unparallelizable quest).
- ✅ **Target `rattle/rbsp` first as the 10x shared foundation** (`BitReader`,
  `start_code`, `escape`/`unescape`, CABAC `Engine`) alongside independent
  per-crate quests so H.264, H.265, MPEG-TS, and RTSP all inherit the shared
  bitstream/CABAC gains while other crates progress in parallel.

### Shared Engineering Standard for Child Quests

1. **Compute the hardware ceiling first**: before editing code, record the
   theoretical hardware limit for the target hot path on the test CPU/GPU
   (e.g., GB/s vs L2/DRAM memcpy bandwidth, cycles/bin or cycles/pixel vs
   execution port throughput, Amdahl core scaling given the irreducible serial
   fraction, or hardware video engine fps/frame-time at pipeline depth `N`).
2. **Profile before guessing**: use `swole sim` / `swole inspect` (on x86-64
   Linux) and hardware counters (`perf`) / disassembly to identify the true
   bottleneck; do not optimize unprofiled guesses.
3. **Iterate and keep only measured gains**: vet every change with ≥5
   alternating gated A/B trials (`quest context perf`), reporting median and
   range; revert any hypothesis that does not produce a reproducible win.
4. **Fix upstream when `mir2rs` / `rattle` is the wall**: never add ugly `.rt`
   workarounds or `unsafe` shims to paper over missing MIR ops or codegen
   gaps — file a grounded issue on `kixel-ai/rattle` or `kixel-ai/snek` naming
   the crate, hot function, disassembly, and measured gap (linking existing
   [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) for
   `noalias`/`inbounds` and `codec-simd-mir-ops` where applicable).
5. **Preserve proofs and exactness**: keep all `.rt` cores `#![total]`,
   `#![never_panics]`, zero-`unsafe`, OOM-atomic, and bit-exact against their
   reference oracles (`99/99` H.264.1, `136/136` H.265.1, `12/12` RFC 8251,
   `f64` YUV/AAC/AEC models), refreshing `mir/` via `just rattle-prove` and
   checking native + `wasm32 +simd128` parity and size budgets.

## Related

- [h264-decode-perf-recovery](/quest/m1/h264-decode-perf-recovery.md) - `m1` pre-port decode recovery (`#937`)
- [h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md) - `#938`/`#939` encoder alloc/multi-ref fixes and compression sweep
- [h265-decoder-pooling-and-size-budgets](/quest/m2/h265-decoder-pooling-and-size-budgets.md) - H.265 buffer pooling and `avx2-roots`
- [opus-perf-parity](/quest/m2/opus-perf-parity/README.md) - existing Opus performance epic
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - upstream `mir2rs` proved `noalias`/`inbounds` and `codec-simd-mir-ops` lowering
