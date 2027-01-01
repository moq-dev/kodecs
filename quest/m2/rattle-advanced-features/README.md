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
`core::algebra` / `KeyedMutex` / `extern "C"` Rattle features inside this
specific `m2` feature-adoption epic (those capabilities are now tracked
separately for `kodecs-h264`'s threaded encoder and the 9 hardware/OS driver
rewrites in [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md),
[hw-portable-cores](/quest/m2/hw-portable-cores/README.md), and
[hw-rattle-drivers](/quest/m3/hw-rattle-drivers/README.md), gated on
[kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240),
[kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241),
[kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932), and
[kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933));
modifying `unsafe` in `.rt` (e.g. `Simd::unchecked_*`, which remain forbidden
in `.rt`).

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
  the `kodecs-h264` encoder port** (completed;
  rejected: porting `f64` rate control and ME search heuristics into `.rt`;
  deferring until PR #801 lands).
  **Amended 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite,
  [#1011](https://github.com/moq-dev/kodecs/pull/1011))**: the initial
  untrusted-heuristic split landed, and porting `encode/rate.rs`,
  `encode/macroblock/*`, and `encode/rows.rs` into native Rattle is now
  scheduled in
  [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md) under the
  repo-wide directive to retire hand-written Rust across `kodecs`.
- ✅ **Vectorize `kodecs-opus` with bit-exact lane-parallel `std::simd` and
  replace its 4 host-libm escapes with `f64::*_nearest`**, keeping 100%
  bit-exact libopus 1.6.1 parity (`12/12` RFC 8251 and `moq-audio` streams)
  and skipping `Simd::*_faithful` on Opus.
  **Amended 2026-12-29 (`/quest-plan` audit of `#823` and long-term direction
  pass)**: revert crate-wide `avx2 = true` in `kodecs-opus/snek.toml` (+708 KiB
  / +80% native round-trip bloat for 0% wall-clock gain on `snek-v0.2.0`) while
  **keeping** all four proven bit-exact `std::simd` loops unconditionally
  ([#848](https://github.com/moq-dev/kodecs/pull/848)),
  and re-evaluate per-function AVX2 on those loops once `snek-v0.3.0` ships
  (bump-snek-v0-3-0).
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
  `kodecs-srt`, `kodecs-h264`, `kodecs-h265`, `kodecs-yuv`,
  `rattle/rbsp`) and therefore rewrite those crates' `mir/` digests; when a
  parallel sibling lands first, merge `origin/main` cleanly and rerun
  `just rattle-prove` on Linux rather than resolving `mir/` digests by hand.
- Ground performance or size claims in before/after measurements on native and
  `wasm32` where relevant, and document clearly what Rattle proves vs what
  remains tested only.

## Related

- [opus-box-no-more](/quest/m2/rattle-advanced-features/opus-box-no-more.md) - retire temporary `State<T>` shim and prove Opus `no_more` directly over `Box`, waiting on [rattle#144](https://github.com/kixel-ai/rattle/issues/144)
- [kodecs#835](https://github.com/moq-dev/kodecs/issues/835)
- [amf0-flv-cursor-replay](/quest/m2/rattle-advanced-features/amf0-flv-cursor-replay.md) - prove replay of validated AMF0 and FLV cursors
- [adopt-fail-closed-mir-freshness](/quest/m1/adopt-fail-closed-mir-freshness.md) - fail-closed MIR and materialized-Rust freshness on top of `snek-v0.3.0` (`kixel-ai/snek#691`), pulled forward to `m1`
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - `snek-v0.4.0` pin bump, multi-root `crates = [...]` (`kixel-ai/snek#825`), and `just/rattle.py` staging retirement
- [h265-export-parameter-set-methods](/quest/m2/rattle-advanced-features/h265-export-parameter-set-methods.md) - make `Hrd.sub_layers` `[Option<SubLayerHrd>; 7]` so `kodecs-h265` exports parameter-set `&self` / `&Sps` methods directly from Rattle on pinned `snek-v0.3.0`
- [snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md) - Stage 1 non-publishing `snek release plan` shadow CI gate on top of `bump-snek-v0-4-0-multi-root` (`snek-v0.4.0`, including `kixel-ai/snek#819`/`#859`)
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - Stage 2 cutover replacing `release-plz` with `snek release` and retiring `.release-plz.toml`
- [kixel-ai/snek#661](https://github.com/kixel-ai/snek/issues/661) - upstream `arena`/`bump` stdlib exposure
- [kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662) - upstream `ForTests.antt`, `stack-depth`, and `antt report`
