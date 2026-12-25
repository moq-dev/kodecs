# [L] Port kodecs-h264 CABAC and motion compensation to native Rattle

## Goal

Replace `kodecs-h264`'s `Arith` CABAC engine and luma/chroma motion-compensation SIMD and assembly kernels with proven native Rattle crates graduated from `kixel-ai/rattle2`, retiring `mc.rs`'s Verus memory-contract proofs once Rattle contracts cover those calls while keeping crates.io tarballs building offline with plain `cargo` and no `snek`.

Non-goals: porting intra prediction, transforms, deblocking, or reconstruction; retiring Verus proofs on CAVLC, reference pictures (`refs.rs`), picture sizes (`picture.rs`), or syntax parsers (`syntax/*`).

## Plan

Prior maintainer decision (2026-12-25, on [kixel-ai/rattle2#325](https://github.com/kixel-ai/rattle2/pull/325) and [moq-dev/kodecs#568](https://github.com/moq-dev/kodecs/issues/568)):

- ✅ Port `kodecs-h264`'s CABAC engine and motion compensation first to native Rattle through `rattle2`'s `m9/graduate` pipeline (rejected: porting the full decoder at once; keeping handwritten `unsafe` intrinsics and assembly).

Implementation:

1. **CABAC engine (`kodecs-h264/src/decode/cabac.rs`)**:
   - Replace `Arith` with the graduated Rattle CABAC engine (starting from `rattle/h264_cabac_spike`), keeping binarizations and syntax elements in Rust.
   - Update call sites that previously copied `Arith` into a local to borrow it instead (since the Rattle engine is non-`Copy` because `terminate` consumes it).
2. **Motion compensation (`kodecs-h264/src/decode/mc/`, `kodecs-h264/src/decode/mc.rs`)**:
   - Replace the luma and dual-plane chroma kernels (including handwritten `unsafe` intrinsics and assembly) with the graduated Rattle motion-compensation crate (starting from `rattle/h264_mc_spike` with fused `pack_u8`/`avg_u8` and dual-plane `chroma_pair`).
   - Port weighted prediction and picture-edge clamping or keep them behind a safe Rust wrapper matching ITU-T H.264 8.4.2.2 bit for bit.
3. **Retire MC Verus proofs & update trust-boundary docs**:
   - Retire `kodecs-h264/src/decode/mc.rs`'s Verus raw-pointer memory-contract proofs once Rattle contracts cover those calls, keeping CAVLC, `refs.rs`, `picture.rs`, and `syntax/*` Verus proofs intact.
   - Update `kodecs-h264/README.md` and `kodecs-h264/src/decode/mod.rs` to state clearly what Rattle proves about MIR, what Verus proves, and what is tested only (including `mir2rs` codegen and its isolated generated runtime).
4. **Toolchain, packaging & verification**:
   - Reuse the `snek`, HTTPS MIR fetch, and crates.io `.rs` materialization integration established for [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md).
   - Verify bit-exact 99/99 ITU-T H.264.1 conformance in debug, release, ASan, and `wasm32`, verify `cargo package` builds offline with plain `cargo` and no `snek`, run `nix develop --command just ci` (including `just verify`) and `just reference`, and report before/after x86-64, ARM64 NEON, and `wasm32` `simd128` decode benchmarks in PR `## Validation`.

## Hosts

- linux - `just ci`, Verus, `just reference`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Waiting

- kixel-ai/rattle2: fused `pack_u8`/`avg_u8` SIMD lowering and dual-plane `chroma_pair` (`quest/m9/consumer-seams/h264-mc-simd-fusion.md`, re-measured on x86-64 and ARM64) plus `m9/graduate` standalone `snek`, HTTPS MIR fetch, and crates.io `.rs` materialization (`quest/m9/graduate/{snek-standalone,mir-https-r2}.md`). Clear when `h264-mc-simd-fusion.md` and the graduation toolchain quests merge in `kixel-ai/rattle2` and a pinned `snek` release materializes crates.io Rust sources.

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes the shared `snek`, R2 MIR, and crates.io `.rs` materialization integration in `flake.nix`, `justfile`, `quest.toml`, and workflows that this quest reuses

## Closes

- [#568](https://github.com/moq-dev/kodecs/issues/568)

## Related

- [Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle](/quest/m2/rattle-port/kodecs-h264.md) - follows this quest to port the rest of `kodecs-h264` to native Rattle
- [Verify kodecs-h264 MC guard and align Verus/unsafe docs](/quest/m1/h264-mc-verus-tcb.md) - closes the live MC Verus TCB and doc gap before native Rattle replaces `mc.rs`
