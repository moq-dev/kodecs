# [S] Replace MP4Box.js in the browser lab with WASM kodecs-mp4

## Goal

Remove `mp4box` (MP4Box.js 2.6.0) from `demo/` and demux MP4/fMP4 uploads in
the browser lab using our own proven native-Rattle `kodecs-mp4` compiled into
`demo/wasm/`, fulfilling `VISION.md`'s commitment to dogfood our own WASM
crates instead of third-party JS demuxers.

Non-goals: adding new tabs or UI features to `demo/web/`; changing
`kodecs-mp4`'s public Rust API unless a genuine usability gap surfaces during
dogfooding.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Replace `mp4box` in `demo/` with our own WASM `kodecs-mp4` rather than
  bundling third-party MP4Box.js alongside a proven native-Rattle MP4 crate in
  the same repository (rejected: keeping `mp4box` in `demo/package.json` and
  `just/demo.just`).

1. **Wire `kodecs-mp4` into `demo/wasm/`**:
   - Add `kodecs-mp4 = { path = "../../kodecs-mp4" }` to `demo/wasm/Cargo.toml`
     (note: `kodecs-mp4` already passes `wasm32-unknown-unknown` checks in
     `just/gate.just:328`).
   - Expose a focused `wasm-bindgen` MP4/fMP4 track + sample extraction entry
     point in `demo/wasm/src/lib.rs` covering everything `demo/web/` currently
     reads from MP4Box.js (extracting H.264/H.265 codec config `avcC`/`hvcC`
     records, converting length-prefixed samples to Annex-B NAL units, and
     returning track metadata and sample bytes for the Inspector).
2. **Delete `mp4box` from `demo/` and `just/demo.just`**:
   - Update `demo/web/` to call the new `demo/wasm` `kodecs-mp4` binding
     instead of `mp4box.js`.
   - Remove `"mp4box"` from `demo/package.json` (refreshing `demo/bun.lock`),
     remove the `bun build demo/node_modules/mp4box/...` and
     `cp demo/node_modules/mp4box/LICENSE demo/dist/assets/mp4box.txt` lines
     from `just/demo.just:19,24`, and remove any MP4Box.js notice/reference
     from `demo/README.md` and `demo/web/`.
3. **Verification**:
   - Run `nix develop .#demo --command just demo-test` on Linux (including an
     MP4 demux test case in `demo/tests/smoke.js` exercising both seekable MP4
     and fragmented fMP4 inputs), compare before/after `demo/dist/` total
     raw and Brotli bundle sizes, and run `nix develop --command just ci`.

## Hosts

- linux - run `nix develop .#demo --command just demo-test` and `just ci`.

## Related

- [wasm-simd-and-size-gates](/quest/m1/wasm-simd-and-size-gates.md) - wires `just demo-test` into Nightly
