# [S] Rewrite site/wasm H.264+YUV loopback logo from Rust/wasm-bindgen to native Rattle via snek js

## Goal

Replace `site/wasm/src/lib.rs` (139 LOC, `wasm-bindgen` + Rust crate over
`kodecs-h264` and `kodecs-yuv`) with a pure native Rattle facade compiled
directly to `wasm32` via `snek js` (`mir2llvm -> wasm32`), deleting
`site/wasm/Cargo.toml`, `site/wasm/src/lib.rs`, and `wasm-bindgen` from the
website build while keeping [kodecs.kixel.me](https://kodecs.kixel.me) passing
`just site-test` with smaller or equal gzipped WASM size.

Non-goals: rewriting `demo/wasm` (owned by
[demo-wasm-to-snek-js](/quest/m3/retire-rust-shells/demo-wasm-to-snek-js.md));
changing `site/public` visual design.

## Plan

1. **Create native Rattle `site/wasm` crate (`snek.toml`, `src/main.rt`) and register its root**:
   - Register `site/wasm` in root `snek.toml`'s `crates = [...]` list and
     extend `just/rattle.py`'s `discover()` (currently only `rattle/` and
     `kodecs-*`) and `quest.toml`'s `[tests.rattle]` paths so `just rattle-prove`
     and `just rattle-check` discover and verify `site/wasm`.
   - Depend on `kodecs_h264` and `kodecs_yuv` Rattle library entries
     (`src/lib.rt`) and port `Loopback` (RGBA -> I420 -> H.264 encode -> H.264
     decode -> RGBA) into `.rt` (`#![total]`, `#![never_panics]`).
   - Build via `snek js` (`mir2llvm -> wasm32` with `+simd128` once LLVM 23's
     `lshr` bug is resolved) using zero-copy `reserve()`/`withView()` in the
     site worker JS.
2. **Delete Rust/`wasm-bindgen` from `site/wasm/` and update build/CI**:
   - Delete `site/wasm/Cargo.toml`, `site/wasm/Cargo.lock`, and
     `site/wasm/src/lib.rs`.
   - Update `just/site.just`, `quest.toml`, and `.github/workflows/site.yml`
     to invoke `snek js` instead of `wasm-bindgen` / `cargo` for `site/wasm`.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit `site/wasm/mir/` records.
   - Run `nix develop .#demo --command just site-test` (headless Chromium
     verification) and compare before/after gzipped/brotli WASM sizes in PR
     `## Validation`.

## Hosts

- linux - run `just rattle-prove`, `nix develop .#demo --command just site-test`, and `just ci`.

## Required

- [kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md) - moves full H.264 `Decoder` into `.rt`
- [kodecs-h264-encoder-macroblock-me](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-macroblock-me.md) - moves full single-threaded H.264 `Encoder` into `.rt`
- [kodecs-yuv-image-and-scaler](/quest/m2/shrink-rust-shells/kodecs-yuv-image-and-scaler.md) - moves `kodecs-yuv` whole-image RGBA/I420 conversion into `.rt` and adds `kodecs-yuv/src/lib.rt`
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - enables multi-root `snek.toml` across `kodecs-*` and `site/wasm`

## Waiting

- kixel-ai/snek: `snek js --features +simd128` unblocked after LLVM 23's `wasm32 +simd128` 8/16-bit `lshr` miscompilation is fixed (tracked alongside [kixel-ai/snek#887](https://github.com/kixel-ai/snek/issues/887) and `mir2llvm/src/web/simd128.rs`); verify with `gh issue view 887 -R kixel-ai/snek --json state` and `snek js` `+simd128` probe
