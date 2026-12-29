# [S] Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds

## Goal

Update `kodecs`'s pinned `snek` toolchain from `snek-v0.2.0` to `snek-v0.3.0`
in `snek.toml` and `nix/snek-v0.3.0.json` (which `flake.nix` and the Windows
Nightly workflow already read dynamically), adopting per-function AVX2 +
SSSE3/SSE4.1 lowering, uniform SIMD shifts, borrowed safe-boundary ergonomics,
macOS ARM64 proving, and `snek tv` (`mir2llvm-tv`) where applicable, while
deleting the `mir2rs` workarounds `snek-v0.3.0` makes obsolete.

Non-goals: bumping `snek` before `snek-v0.3.0` is published with attested
platform archives; or rewriting `just/rattle.py` gate concurrency (owned by
rattle-gate-and-packaging).

## Plan

1. **Bump the `snek` pin atomically**:
   - Update `[upstream.snek]` in root `snek.toml` and replace
     `nix/snek-v0.2.0.json` with `nix/snek-v0.3.0.json` (holding all four
     platform `SHA256SUMS` entries; `flake.nix` and `.github/workflows/nightly.yml`
     already read the release tag and URL from `snek.toml` and hashes from
     `nix/<release-tag>.json` — do not duplicate hardcoded pins in those files).
   - Update `[rattle]` commit and host compiler/stdlib hashes in root
     `snek.toml` if `snek-v0.3.0` advances the pinned Rattle stdlib bundle,
     and refresh tracked `mir/` records across affected Rattle crates via
     `just rattle-prove`.
2. **Delete obsolete `mir2rs` workarounds unlocked by `snek-v0.3.0`**:
   - **`rattle/kodecs_yuv/src/color.rt:77-86`** (`lower` & `stack`): delete
     the `u16x16 -> u32x8` bitcast-shift-mask workaround now that uniform SIMD
     shifts lower to scalar runtime calls (`kixel-ai/snek` `2b6f03a385`), and
     verify native + `wasm32 +simd128` speed and accuracy tests.
   - **Per-function AVX2 + SSSE3/SSE4.1 lowering (`kixel-ai/snek` `a42d37caae`)**:
     verify `kodecs-h264`, `kodecs-aac`, `kodecs-aec`, `rattle/kodecs_yuv`,
     and `rattle/rbsp` SIMD parity tests and binary sizes improve without
     regressions, and re-evaluate per-function AVX2 on `kodecs-opus`'s four
     lane-vectorized kernels (reverted from crate-wide `avx2 = true` by
     [opus-avx2-and-alloc-cleanup](/quest/m1/opus-avx2-and-alloc-cleanup.md),
     isolating any forced-dispatch test in its own test binary rather than
     `--lib`).
   - **Safe-boundary borrowed arrays/`NonZero`/`Range` (`97052c7cf2`) &
     borrowed `Value` structs (`kixel-ai/snek#629` / PR #639 if included in
     `snek-v0.3.0`)**: delete the manually duplicated Rust reimplementations of
     `Sps::visible_rectangle`, `Sps::max_dpb_size`,
     `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` in
     `rattle/kodecs_h265/src/parser.rs:365-466` once `&self` methods on
     `Vec`-containing `Value` structs are accepted across the `mir2rs`
     boundary (otherwise leave a follow-up note pointing to `kixel-ai/snek#629`).
   - **Automatic `RefUnwindSafe` on opaque `mir2rs` handles
     ([kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699))**:
     if included in `snek-v0.3.0` (or the subsequent release), remove the
     manual `impl std::panic::RefUnwindSafe for api::*` workarounds across
     `kodecs-rtmp/src/lib.rs:49-56`, `kodecs-mpegts/src/lib.rs:60-62`,
     `kodecs-h264`, `kodecs-opus`, and the other crates touched by
     [rattle-ref-unwind-safe](/quest/m0/rattle-ref-unwind-safe.md) so generated
     impls do not collide with `E0119`.
   - Update `AGENTS.md` / `just/rattle.py` proving-host notes if `aarch64-darwin`
     proving ships in `snek-v0.3.0`.
3. **Verification**:
   - Run `nix develop --command just ci`, `just rattle-package`, `just bench`
     (spot-checking H.264/Opus/YUV SIMD), and verify macOS/Linux/Windows
     toolchain pins match `snek-v0.3.0`'s `SHA256SUMS`.

## Hosts

- linux - refresh `mir/` records and run `just ci` and `just rattle-package`.
- macos - verify `aarch64-darwin` `snek-v0.3.0` toolchain and proving if shipped.

## Waiting

- kixel-ai/snek: release `snek-v0.3.0` (tracked in `kixel-ai/snek` `quest/m19/release-snek-v0-3-0.md`); verify with `gh release view snek-v0.3.0 -R kixel-ai/snek` showing all platform archives and `SHA256SUMS`

## Related

- [kixel-ai/snek#629](https://github.com/kixel-ai/snek/issues/629) - borrowed `&T` views for `rattle/kodecs_h265/src/parser.rs` deduplication
