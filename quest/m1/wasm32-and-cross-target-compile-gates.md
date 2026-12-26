# [S] Expand wasm32-unknown-unknown, simd128, no-SSE2, and FFI-stub compile gates in just/gate.just

## Goal

Extend `just/gate.just`'s `clippy` cross-target compile checks so every
pure-Rust crate (`kodecs-h264`, `kodecs-h265`, `kodecs-opus`, `kodecs-mpegts`,
`kodecs-rtmp`, `kodecs-srt`), `kodecs-h264`'s tests and `internals` feature,
`wasm32` `simd128` builds, `x86_64` no-SSE2 fallback builds, and Linux FFI
empty-stub isolation on `wasm32-unknown-unknown` are continuously enforced by
`just ci`.

Non-goals: adding a browser/Wasmtime runtime test harness here (owned by
[wasm-browser-demo.md](/quest/m2/dx-and-demos/wasm-browser-demo.md)), replacing
`kodecs-mpegts`'s `std::time::Instant` API (owned by
[mpegts-wasm32-clock-api.md](/quest/m2/mpegts-wasm32-clock-api.md)), or adding
`no_std` support ahead of the native Rattle ports.

## Plan

Verified gaps on `origin/main` (`just/gate.just:211-226`):

1. **Pure-Rust protocol crates missing from `wasm32-unknown-unknown` gate**:
   - `just/gate.just:211-212` still carries a stale comment saying `kodecs-srt`
     and `kodecs-rtmp` wait on `srt-and-rtmp-deps.md` to drop `getrandom`, even
     though `#622` (`4e83b127e3`) already removed `getrandom` from both crates'
     non-dev dependencies (`kodecs-rtmp` depends only on `bytes` and
     `thiserror`; `kodecs-srt` uses `rand` with `default-features = false`).
   - `kodecs-mpegts` is also omitted from the `wasm32-unknown-unknown` check
     even though all its library dependencies (`bytes`, `kodecs-h264`,
     `kodecs-h265`, `memchr`, `rustc-hash`, `tracing`) compile on `wasm32`.
   - Fix: remove the stale comment and check `kodecs-rtmp`, `kodecs-srt`, and
     `kodecs-mpegts` (`--lib --locked` and `--lib --features fuzz --locked`) on
     `wasm32-unknown-unknown` whenever selected.

2. **Missing `wasm32` `--tests`, `--features internals`, and `+simd128` coverage**:
   - Today `just/gate.just:214-224` runs only `--lib` (default) without
     `--tests`, without `--features internals` on `kodecs-h264`, and without
     `-C target-feature=+simd128` — which is why `1 << 40` in
     `kodecs-h264/src/decode/mc/tests.rs:57` went undetected.
   - Fix:
     - For `kodecs-h264` (zero dev-dependencies) and `kodecs-h265` (zero
       dev-dependencies), check `--lib --tests` on `wasm32-unknown-unknown`
       (plus `--features internals` for `kodecs-h264`).
     - Add a `RUSTFLAGS="-D warnings -C target-feature=+simd128"` check on
       `wasm32-unknown-unknown` for `kodecs-h264`, `kodecs-h265`, and
       `kodecs-opus` (keeping a distinct target-dir or reusing Cargo's feature
       fingerprinting without disturbing the baseline `wasm32` check).

3. **Linux FFI empty-stub isolation on `wasm32-unknown-unknown`**:
   - `just/gate.just:184-199` checks empty-stub compilation of Linux-only FFI
     crates on `x86_64-pc-windows-gnu`, not on `wasm32-unknown-unknown`.
   - Fix: when `kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, or `kodecs-vaapi`
     is selected, run
     `RUSTFLAGS="-D warnings" cargo check --package=<crate> --target wasm32-unknown-unknown --lib --all-features --locked`
     so any accidental unconditional Linux/FFI/`libloading`/`libva` dependency
     in `Cargo.toml` fails the gate immediately. (Add `kodecs-nvenc` to this
     list once [nvenc-platform-gates-and-windows-abi.md](/quest/m1/nvenc-platform-gates-and-windows-abi.md)
     gates it off `wasm32`.)

4. **`x86_64` no-SSE2 fallback compile guard**:
   - On `x86_64` Linux, when `kodecs-h264` is selected, add
     `RUSTFLAGS="-D warnings -C target-feature=-sse2" cargo check -p kodecs-h264 --lib --all-features --locked`
     so compile-time vs runtime SIMD `#[cfg]` mismatches like `mc.rs:888` never
     recur.

Verification:
- Run `nix develop --command just ci --all --no-cache` on x86-64 Linux and
  confirm every added cross-target check passes with `-D warnings` and updates
  no lockfile or flake inputs.

## Hosts

- linux - `wasm32-unknown-unknown` and `x86_64` no-SSE2 checks run in the Linux dev shell
- x86_64 - `-C target-feature=-sse2` targets x86-64

## Required

- [Fix kodecs-h264 SIMD cfg guards, big-endian NEON, AVX2 helper attrs, and 32-bit test shift](/quest/m1/h264-simd-cfg-and-32bit-hardening.md) - fixes `1 << 40` in `kodecs-h264/src/decode/mc/tests.rs` and `-C target-feature=-sse2` in `kodecs-h264/src/decode/mc.rs` required by the new checks

## Related

- [Gate kodecs-nvenc off wasm32/macOS and settle Windows x86_64 NVENC/NVDEC ABI](/quest/m1/nvenc-platform-gates-and-windows-abi.md) - once landed, `kodecs-nvenc` joins the `wasm32` empty-stub check
- [Replace std::time::Instant/SystemTime in kodecs-mpegts with caller-clocked wasm32-safe time](/quest/m2/mpegts-wasm32-clock-api.md) - makes `kodecs-mpegts` usable at runtime on `wasm32`, not only compilable
