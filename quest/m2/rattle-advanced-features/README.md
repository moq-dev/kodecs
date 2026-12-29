# Adopt advanced Rattle and AnTT features across kodecs

## Goal

Apply proven, already-available Rattle and AnTT capabilities across `kodecs`'s
13 native-Rattle crates to statically certify zero-alloc and OOM-free
execution (`specs/Allows.antt`), eliminate 42–210 KiB audio stack copies and
harden Opus early-return state restoration (`Slot` / `do ... finally`), accelerate
verified byte/bit/CRC scanning and H.265 header parsing (`carryless_mul`,
`core::slice::words::find_byte`, `Simd::load_or`, streaming EBSP), close the
Opus SIMD encode gap and verify DSP floats (`f64::*_nearest`,
`Simd::*_faithful`, `RattleFloats.Tracking`), speed up proofs and delete
defensive table clamps (`PREFIX-default_tactic`, `native.Bool.eq_of_all_below`,
`by_decoding`, stdlib rulesets), and adopt `snek-v0.3.0` once released.

Non-goals: adopting Linux-only `std::os::linux` / `std::thread` / `async` /
`core::algebra` / `KeyedMutex` / `extern "C"` Rattle features (all 13 Rattle
crates here are sans-IO portable Rust/WASM translated via `mir2rs`, and Linux
hardware drivers stay thin Rust FFI shells per `AGENTS.md` and `VISION.md`);
modifying `unsafe` in `.rt` (e.g. `Simd::unchecked_*`, which remain forbidden
in `.rt`); or duplicating work already owned by
[rattle-port/kodecs-h264](/quest/m2/rattle-port/kodecs-h264/README.md) or
anti-misuse-apis.

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan` audit of undocumented Rattle and
AnTT features):

- ✅ **Plan the full `m2` portfolio as seven parallel `[S]`/`[M]` quests**
  (splitting `Allows.antt` into zero-alloc `[S]` vs OOM-free fallible `[M]`
  cores so all six Tier-1 quests can be claimed concurrently on pinned
  `snek-v0.2.0` / Rattle `3237c1496b` without waiting on upstream releases,
  plus one gated `snek-v0.3.0` pin-bump quest) (rejected: deferring
  DSP/Opus-SIMD; keeping the audit as a report only; bundling into one
  monolith).
- ✅ **Adopt `examples/zlib`'s untrusted-heuristic + verified-emitter split for
  the `kodecs-h264` encoder port** (updated directly in
  [encoder.md](/quest/m2/rattle-port/kodecs-h264/encoder.md),
  [syntax-writer-and-cavlc.md](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md),
  and
  [kodecs-h264/README.md](/quest/m2/rattle-port/kodecs-h264/README.md);
  rejected: porting `f64` rate control and ME search heuristics into `.rt`;
  deferring until PR #801 lands).
- ✅ **Vectorize `kodecs-opus` with bit-exact lane-parallel `std::simd` and
  replace its 4 host-libm escapes with `f64::*_nearest`**, keeping 100%
  bit-exact libopus 1.6.1 parity (`12/12` RFC 8251 and `moq-audio` streams)
  and skipping `Simd::*_faithful` on Opus.
  **Amended 2026-12-29 (`/quest-plan` audit of `#823` and long-term direction
  pass)**: revert crate-wide `avx2 = true` in `kodecs-opus/snek.toml` (+708 KiB
  / +80% native round-trip bloat for 0% wall-clock gain on `snek-v0.2.0`) while
  **keeping** all four proven bit-exact `std::simd` loops unconditionally
  ([opus-avx2-and-alloc-cleanup](/quest/m1/opus-avx2-and-alloc-cleanup.md)),
  and re-evaluate per-function AVX2 on those loops once `snek-v0.3.0` ships
  ([bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)).
- ✅ **File upstream enablement issues instead of cross-repo quests**:
  [kixel-ai/snek#661](https://github.com/kixel-ai/snek/issues/661) (`arena`/
  `bump` in `snek` `LIBRARY`),
  [kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662)
  (`ForTests.antt`, `tools/stack-depth`, and `antt report` CLI exposure), plus
  downstream `kodecs` use-cases recorded on
  [kixel-ai/snek#629](https://github.com/kixel-ai/snek/issues/629),
  [kixel-ai/rattle#89](https://github.com/kixel-ai/rattle/issues/89)
  (`//antt:solver`), and
  [kixel-ai/rattle#90](https://github.com/kixel-ai/rattle/issues/90)
  (`antt report`/`info`) (rejected: leaving upstream prerequisites undocumented
  only in quests).

Shared rules for every child quest:

- Keep `.rt` modules `#![total]`, `#![never_panics]`, and free of `unsafe`.
- Run `just rattle-prove` on Linux (`x86_64` or `aarch64`), commit refreshed
  `mir/` records, run `nix develop --command just ci`, and verify offline
  `just rattle-package` without `snek` on `PATH`.
- Several quests touch overlapping crates (`kodecs-opus`, `kodecs-aac`,
  `kodecs-aec`, `kodecs-flv`, `kodecs-mp4`, `kodecs-rtmp`, `kodecs-rtsp`,
  `kodecs-srt`, `kodecs-h264`, `rattle/kodecs_h265`, `rattle/kodecs_yuv`,
  `rattle/rbsp`) and therefore rewrite those crates' `mir/` digests; when a
  parallel sibling lands first, merge `origin/main` cleanly and rerun
  `just rattle-prove` on Linux rather than resolving `mir/` digests by hand.
- Ground performance or size claims in before/after measurements on native and
  `wasm32` where relevant, and document clearly what Rattle proves vs what
  remains tested only.

## Related

- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md)
- [kodecs#835](https://github.com/moq-dev/kodecs/issues/835)
- [validated AMF0 and FLV cursor replay](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md)
- [rbsp-and-mpegts-scanning-followup](/quest/m2/rattle-advanced-features/rbsp-and-mpegts-scanning-followup.md) - fixes `#827` start-code SIMD regression, escaped `finish_extension`, and scanning/CRC benchmarks
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)
- [audio-inplace-init-size](/quest/m1/audio-inplace-init-size.md) - replaces `#822` AAC/AEC static blobs with in-place heap init
- [opus-avx2-and-alloc-cleanup](/quest/m1/opus-avx2-and-alloc-cleanup.md) - reverts `#823` crate-wide Opus AVX2 bloat and reconciles `#822` with `Allows.antt`
- [kodecs-h264 encoder port](/quest/m2/rattle-port/kodecs-h264/encoder.md) - updated for untrusted-heuristic + verified-emitter split
- [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121) - upstream fixed-storage `Model` blocker shared by both `kodecs-h264/src/dpb.rt` and `rattle/kodecs_h265/src/dpb.rt` (`#795`)
- [kixel-ai/snek#661](https://github.com/kixel-ai/snek/issues/661) - upstream `arena`/`bump` stdlib exposure
- [kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662) - upstream `ForTests.antt`, `stack-depth`, and `antt report`
