# [L] Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle

## Goal

Graduate `rattle/kodecs_h264` (syntax parsing over graduated `rbsp`) and
`rattle/h264_transform` (SATD/forward/inverse transforms and quantization) from
`kixel-ai/rattle2` and port the remaining `kodecs-h264` decoder (CAVLC,
intra prediction, deblocking, reference picture management, slice/macroblock
reconstruction) and Constrained Baseline encoder to proven `#![total]` /
`#![never_panics]` native Rattle inside `kodecs-h264`, retiring `kodecs-h264`'s
remaining handwritten `unsafe` SIMD kernels and Verus proofs once Rattle proves
the full codec while keeping 99/99 bit-exact ITU-T H.264.1 conformance,
1..N thread encoder determinism, clean-room compliance, and offline crates.io
`.rs` builds intact.

Non-goals: half-pel encoder caching / complexity ME reuse / 64-bit `BitWriter`
([kodecs-h264-encoder-speed.md](/quest/m2/kodecs-h264-encoder-speed.md)),
breaking public API redesign
([kodecs-h264-api-spike.md](/quest/m2/kodecs-h264-api-spike.md)), or expanding
beyond progressive 8-bit 4:2:0 High profile decode / Constrained Baseline
encode.

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Port the remainder of `kodecs-h264` to native Rattle after
  [kodecs-h264 CABAC and motion compensation](/quest/m2/kodecs-h264-cabac-mc-rattle.md)
  and gate `kodecs-h264` big features (`kodecs-h264-encoder-speed`,
  `h264-streaming-slice-header`, `kodecs-h264-api-spike`) on this port so those
  changes land once in Rattle instead of twice.

Staged implementation (may split into sequential sub-quests or stacked PRs at
claim time if a single PR becomes too wide):

1. **Graduate H.264 syntax and transform/quant kernels from `kixel-ai/rattle2`**:
   - Graduate `rattle/kodecs_h264` (built on `rbsp` graduated in
     [kodecs-h265-rattle.md](/quest/m2/kodecs-h265-rattle.md), picking up
     [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290)'s
     streaming EBSP reader if landed) to replace `kodecs-h264/src/syntax/{bits,nal,parser,pps,scaling,slice,sps}.rs`,
     preserving `Config::max_level` byte-0 NAL budgeting
     ([h264-decoder-max-level-budget.md](/quest/m1/h264-decoder-max-level-budget.md))
     and retiring the `syntax/*` Verus proofs.
   - Graduate `rattle/h264_transform` (`satd4x4`, `forward4x4`, `quant4x4`,
     `satd16x4`, `satd16x16`, inverse transform kernels) to replace handwritten
     `unsafe` SIMD in `kodecs-h264/src/decode/transform/simd.rs` and
     `kodecs-h264/src/encode/kernels.rs`.
2. **Port remaining decoder modules**:
   - Port `kodecs-h264/src/decode/{cavlc,intra,deblock,deblock/strength,refs,picture,sei,slice,slice/cabac,slice/inter,macroblock,state,tables,unescape,decoder}.rs`
     to proven `#![total]` / `#![never_panics]` `.rt` modules building on
     [kodecs-h264-cabac-mc-rattle.md](/quest/m2/kodecs-h264-cabac-mc-rattle.md)'s
     CABAC and MC crates, keeping clean-room rules (`AGENTS.md`: ITU-T H.264
     spec, papers, OpenH264/edge264 only — never x264/FFmpeg source).
   - Once Rattle proves `syntax/*`, `cavlc.rs`, `refs.rs`, and `picture.rs`,
     retire the remaining `kodecs-h264/verify/` Verus proofs and update
     `kodecs-h264/README.md` (and note any `AGENTS.md` / `justfile` /
     `flake.nix` Verus cleanup with maintainer agreement if `kodecs-h264` was
     the last Verus consumer).
3. **Port Constrained Baseline encoder**:
   - Port `kodecs-h264/src/syntax/write.rs` and
     `kodecs-h264/src/encode/{cavlc,colour,intra,macroblock,macroblock/inter,rate,slice,mod}.rs`
     into proven `.rt` modules, keeping `std::thread` row-parallel dispatch
     (`encode/rows.rs`) in the thin Rust shell around proven per-MB/per-row
     Rattle cores while preserving 1..N thread byte-identity and `just compression`
     BD-rate parity.
4. **Verification & shadow retirement**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux with
     `targets = ["host", "asan", "wasm32", "armv7", "simd"]` where vectorized.
   - Verify 99/99 bit-exact ITU-T H.264.1 conformance in debug, release, ASan,
     and `wasm32`, `just reference`, `just compression` BD-rate & speed
     (x86-64, ARM64 NEON, `wasm32` `simd128`), `nix develop --command just ci`,
     and offline `cargo package` without `snek`.
   - Migrate any unique `rattle2/parity/kodecs` H.264 vectors into permanent
     tests and file retirement of `rattle/kodecs_h264` and
     `rattle/h264_transform` in `kixel-ai/rattle2`.

## Hosts

- linux - `just ci`, `just reference`, `just compression`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes shared `snek`, `rbsp`, R2 MIR, and offline crates.io `.rs` materialization
- [Port kodecs-h264 CABAC and motion compensation to native Rattle](/quest/m2/kodecs-h264-cabac-mc-rattle.md) - graduates CABAC and motion-compensation Rattle kernels first ([#568](https://github.com/moq-dev/kodecs/issues/568))

## Related

- [Cache half-pel reference planes, reuse complexity ME, and use a 64-bit BitWriter in kodecs-h264](/quest/m2/kodecs-h264-encoder-speed.md) - gated on this port
- [Parse H.264 slice headers zero-alloc via streaming EBSP reader and drop VA-API double-framing](/quest/m2/h264-streaming-slice-header.md) - gated on this port
- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - gated on this port
- [Build static browser/WASM interactive demo suite for H.264, H.265, and Opus](/quest/m2/dx-and-demos/wasm-browser-demo.md) - gated on this port
- [Enforce Config::max_level NAL budget from byte 0 in kodecs-h264 Decoder](/quest/m1/h264-decoder-max-level-budget.md) - preserve byte-0 budget enforcement in graduated Rattle syntax/decoder
- [Clear DPB references and sequence order state in kodecs-h264 Decoder::flush](/quest/m1/h264-flush-unmark-refs.md) - preserve `Decoder::flush()` reference clearing in Rattle
- [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290) - streaming EBSP reader in `rattle/rbsp`
