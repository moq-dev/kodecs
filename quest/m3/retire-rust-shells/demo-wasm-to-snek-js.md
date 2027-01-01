# [M] Rewrite demo/wasm browser lab from Rust/wasm-bindgen to native Rattle via snek js

## Goal

Replace `demo/wasm/src/lib.rs` (376 LOC) and `demo/wasm/src/mp4.rs` (135 LOC)
— the `wasm-bindgen` Rust bindings for the browser lab over `kodecs-h264`,
`kodecs-h265`, `kodecs-mp4`, and `kodecs-opus` — with a pure native Rattle
crate compiled directly to `wasm32` via `snek js` (`mir2llvm -> wasm32`),
retiring `wasm-bindgen` and `demo/wasm/Cargo.toml` completely while passing
`just demo-test` (Chromium timings, WebCodecs pixel parity, and WASM size
budgets).

Non-goals: rewriting `site/wasm` (owned by
[site-wasm-to-snek-js](/quest/m3/retire-rust-shells/site-wasm-to-snek-js.md));
changing `demo/` UI features beyond wiring the `snek js` worker API.

## Plan

1. **Create native Rattle `demo/wasm` crate (`snek.toml`, `src/main.rt`, `src/mp4.rt`) and register its root**:
   - Register `demo/wasm` in root `snek.toml`'s `crates = [...]` list and
     extend `just/rattle.py`'s `discover()` and `quest.toml`'s `[tests.rattle]`
     paths so `just rattle-prove` and `just rattle-check` discover and verify
     `demo/wasm`.
   - Depend on `kodecs_h264`, `kodecs_h265`, `kodecs_mp4`, and `kodecs_opus`
     Rattle library entries (`src/lib.rt`, adding `lib.rt` to `kodecs-mp4` and
     `kodecs-opus` if absent) and port `Parser`, H.264/H.265 decode/encode lab
     handles, Opus PLC lab handle, and `Mp4` Annex-B demuxer (`mp4.rs`) into
     `.rt` (`#![total]`, `#![never_panics]`).
   - Build via `snek js` (`mir2llvm -> wasm32 +simd128`) and wire the browser
     worker (`demo/`) to use `snek js` `reserve()`/`withView()`/`arena()`
     zero-copy typed arrays.
2. **Delete Rust/`wasm-bindgen` from `demo/wasm/` and `flake.nix` `devShells.demo`**:
   - Delete `demo/wasm/Cargo.toml`, `demo/wasm/Cargo.lock`, and
     `demo/wasm/src/*.rs`.
   - Update `just/demo.just`, `just/invariants.py`, `quest.toml`,
     `flake.nix` (removing `pkgs.wasm-bindgen-cli` once `site/wasm` is also
     migrated), and `.github/workflows/site.yml`.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit `demo/wasm/mir/` records.
   - Run `nix develop .#demo --command just demo-test` (Chromium WebCodecs
     pixel comparisons, frame timings, and full WASM module size) and record
     before/after measurements in PR `## Validation`.

## Hosts

- linux - run `just rattle-prove`, `nix develop .#demo --command just demo-test`, and `just ci`.

## Required

- [site-wasm-to-snek-js](/quest/m3/retire-rust-shells/site-wasm-to-snek-js.md) - proves the `snek js` browser pipeline on the smaller logo crate first
- [kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md) - puts full H.265 parser/decoder in `.rt`
- [kodecs-mp4-rtsp-aec-remaining](/quest/m2/shrink-rust-shells/kodecs-mp4-rtsp-aec-remaining.md) - puts full MP4 `Index` in `.rt`

## Waiting

- kixel-ai/snek: `snek js --features +simd128` unblocked after LLVM 23's `wasm32 +simd128` 8/16-bit `lshr` miscompilation is fixed (tracked alongside [kixel-ai/snek#887](https://github.com/kixel-ai/snek/issues/887)); verify with `gh issue view 887 -R kixel-ai/snek --json state` and `snek js` `+simd128` probe
