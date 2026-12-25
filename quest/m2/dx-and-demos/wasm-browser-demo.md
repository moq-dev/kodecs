# [L] Build static browser/WASM interactive demo suite for H.264, H.265, and Opus

## Goal

Ship a zero-install, zero-backend static web demo under `demo/` compiling `kodecs-h264`, `kodecs-h265`, and `kodecs-opus` to WASM so anyone can inspect bitstreams, compare `kodecs-h264` pixel-for-pixel against browser WebCodecs `VideoDecoder`, visualize sub-frame partial-NAL decoding, test real-time safe-Rust Opus PLC/DTX/`final_range`, and run a live browser H.264 encode→decode round-trip—verified by headless Chromium tests and ready for static Cloudflare Pages deployment.

Non-goals: publishing npm packages (`@moq/*` JS packaging stays in `moq-dev/moq`, e.g. `quest/0.24/replace-libav-with-kodecs-wasm.md`), adding `wasm-bindgen` or Node dependencies to root `Cargo.toml`/`Cargo.lock` or `just ci`, running a backend server, or adding binary fixtures over 500 KiB.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` — delegated):

- ✅ Build a self-contained static browser demo under `demo/` with an isolated Cargo `[workspace]` (`demo/wasm/Cargo.toml`) targeting Cloudflare Pages, verified by a headless Chromium smoke test, while dropping standalone npm package publishing from `kodecs` (rejected: adding `wasm-bindgen` to root `Cargo.toml`; publishing `@moq/kodecs-*` npm packages prematurely alongside `moq-dev/moq`'s `0.24` WASM plan).

Decided 2026-12-25 (maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Block behind the native Rattle ports of `kodecs-h265`, `kodecs-h264`, and `kodecs-opus` so the browser demo showcases and measures the graduated Rattle codecs (and re-evaluate `snek js` / `mir2wasmgc` alongside `mir2rs` `wasm32` + `wasm-bindgen` once those ports land).

Implementation:

1. **Isolated WASM wrapper crate (`demo/wasm/`)**:
   - Create `demo/wasm/Cargo.toml` with its own `[workspace]` (mirroring `kodecs-h264/verify/Cargo.toml`) so `wasm-bindgen` never enters root `Cargo.lock` or `just ci`. Depend on `kodecs-h264`, `kodecs-h265`, and `kodecs-opus` via relative path.
   - Expose clean, minimal JS/WASM bindings for:
     - H.264 decoder (whole-AU and chunked `Decoding::push`/`finish` with macroblock progress + cropped I420 plane export + `flush()` drain), H.264 encoder (`Rate::Quantizer`/`Variable`/`Constant`, live `set_rate`, forced keyframes, PSNR vs source), and H.264/H.265 syntax inspection (`Parser`, `Sps`, `Pps`, `Vps`, `SliceHeader`, `check_decoder_scope`).
     - Opus encoder + decoder (`Mapping::family0`, bitrate, frame duration, DTX, exact-length PLC, `final_range`, `in_dtx`, TOC mode/bandwidth inspection).
   - Build with release size profile (`opt-level = "z"`, `lto = true`, `codegen-units = 1`) and `wasm-opt -Oz`, recording raw + brotli `.wasm` sizes for display in the UI.
2. **Static browser frontend (`demo/web/`)**:
   - Keep zero backend requirements (plain static assets built via an isolated `just demo-build` recipe / dedicated `.#demo` Nix shell in `flake.nix` carrying `wasm-bindgen-cli`, `binaryen`, and `bun` or `esbuild`).
   - Bundle tiny, permissively licensed test fixtures (total binary assets strictly under 500 KiB—e.g. a compact cropped High-profile B-frame `.h264` fixture, an `.h265` fixture, and synthetic/short PCM speech+music audio) plus drag-and-drop for local `.h264`/`.265`/`.mp4` files.
   - Implement three interactive tabs:
     1. **H.264 / H.265 Inspector & WebCodecs Diff**: Web Worker decoding with `kodecs-h264` WASM (WebGL2 YUV420→RGB shader) alongside browser WebCodecs `VideoDecoder` when supported, displaying live max pixel Δ, PSNR, SHA-256 match badge, frame decode time, a 1200-byte RTP partial-NAL chunking slider visualizing macroblock decode progress before NAL end, and an expandable NAL/SPS/PPS/VUI/slice syntax tree (including H.265 via `kodecs-h265`).
     2. **Safe-Rust Opus Playground**: `AudioWorklet`/Worker running `kodecs-opus` WASM on bundled audio or live mic (`getUserMedia`), with live sliders for bitrate (6–256 kbps), frame duration (2.5–60 ms), DTX toggle, and packet-loss % + burst length (exercising exact-length PLC), plus live SILK/Hybrid/CELT TOC mode badge, `in_dtx`, `encoder.final_range() == decoder.final_range()` lock indicator, and A/B raw-vs-decoded toggle.
     3. **Live H.264 Round-Trip**: synthetic moving test pattern or webcam frame → WASM `Encoder::encode` with live `set_rate` (QP / VBR / CBR) and keyframe button → `Decoder` → rendered frame, live PSNR, actual kbps, Annex B NAL breakdown, and `.wasm` bundle size badge.
3. **Automated browser verification & deployment**:
   - Add `just demo-build` and `just demo-test` running a headless Chromium smoke test verifying all three tabs load cleanly, decode/encode produce expected digests/invariants (pixel-exact H.264 match, Opus `final_range` match, non-zero PSNR on round-trip), and zero console/page errors occur.
   - Document static Cloudflare Pages build/deploy settings in `demo/README.md` and link the demo from root `README.md`.
   - On PR launch, file a follow-up GitHub issue asking the maintainer to review/try the deployed demo (per `quest guide`).
4. **Verification**:
   - Run `nix develop --command just demo-build` and `just demo-test`.
   - Run `nix develop --command just ci` and confirm root `Cargo.lock` and default `devShells.default` are unaffected.

## Hosts

- linux - build WASM demo and run headless Chromium smoke tests

## Required

- [Gate wasm32-unknown-unknown compilation for pure-Rust codecs](/quest/m2/dx-and-demos/wasm32-compile-gate.md) - provides the `wasm32-unknown-unknown` target in `flake.nix` and keeps core crates WASM-clean
- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - builds the demo against the graduated Rattle `kodecs-h265` API
- [Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle](/quest/m2/rattle-port/kodecs-h264.md) - builds the demo against the graduated Rattle `kodecs-h264` codec
- [Port kodecs-opus range coder, SILK, and CELT to native Rattle](/quest/m2/rattle-port/kodecs-opus.md) - builds the demo against the graduated Rattle `kodecs-opus` codec

## Related

- [Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples](/quest/m2/dx-and-demos/docs-and-examples.md) - root `README.md` links to the live demo
- [Add on-demand benchmark, quality, and binary-size report pipeline](/quest/m2/dx-and-demos/reproducible-benchmark-report.md) - shares `.wasm` bundle-size measurement conventions
- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - simplifies the H.264 WASM binding if landed first
