# [S] Add executed WASM parity and size-budget gates for kodecs-mp4 and kodecs-webrtc

## Goal

Add executed Node `wasm32` parity examples (matching `just parity` in
`just/gate.just:449-467,506-520`) and gated `wasm-opt -Oz` / Brotli size
probes (`scripts/bench-size.sh`, `scripts/size-budgets.json`, and
`BENCHMARKS.md`) for `kodecs-mp4` and `kodecs-webrtc` (default features,
without `session`), closing the verification gap for the two browser-targeted
container/protocol crates promised in `VISION.md`.

Non-goals: enabling `kodecs-webrtc`'s `session` feature on `wasm32` (DTLS/X.509
requires OS randomness; `README.md:106` explicitly scopes `kodecs-webrtc` on
WebAssembly to "all but DTLS"); adding npm/JS packaging (owned by
`moq-dev/moq` per `VISION.md`); or gating non-browser crates (`kodecs-rtmp`,
`kodecs-srt`, `kodecs-flv`, `kodecs-mpegts`) on WASM size budgets.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Extend executed Node WASM parity and `scripts/size-budgets.json` beyond
  the 6 codec crates to cover `kodecs-mp4` (replacing MP4Box.js) and
  `kodecs-webrtc` (default features: SDP/ICE/RTP/RTCP/SRTP/packetizers/ring)
  so browser footprint regressions and 32-bit/WASM runtime miscompiles are
  caught mechanically (rejected: keeping `kodecs-mp4` and `kodecs-webrtc` at
  `cargo check --target wasm32-unknown-unknown` only).

1. **Add executed `examples/parity.rs` for `kodecs-mp4` and `kodecs-webrtc`**:
   - Add a `parity` example to `kodecs-mp4` exercising fMP4/CMAF muxing,
     reading, sample flags, and indexing/recording round-trips with deterministic
     byte-exact assertions (matching `kodecs-h265`/`kodecs-yuv`'s `just parity`
     pattern so any mismatch traps inside WASM).
   - Add a `parity` example to `kodecs-webrtc` (default features, no `session`)
     exercising WHIP/WHEP SDP parse/write, ICE STUN framing, RTP/RTCP
     depacketize/packetize, SRTP encrypt/decrypt, and `SharedRing` fanout with
     deterministic byte-exact assertions.
   - Wire `just parity kodecs-mp4` and `just parity kodecs-webrtc` into
     `just/gate.just:449-467` (and update `README.md` / `llms.txt:23` to list
     all 8 crates executed in Node).
   - Verify `kodecs-mp4/Cargo.toml` and `kodecs-webrtc/Cargo.toml` `include`
     lists package the new examples cleanly for `just rattle-package`.
2. **Add WASM (and native) size probes and budgets**:
   - Add `mp4` and `webrtc` WASM probes (plus native probes if matching the
     `scripts/bench-size.sh` table) to `scripts/bench-size.sh`, exercising real
     mux/demux and SDP/SRTP/packetizer entry points so LLVM cannot dead-code
     strip the cores.
   - Measure baseline sizes on Linux and add 12%-headroom ceilings to
     `scripts/size-budgets.json` (matching the existing convention in
     `scripts/size-budgets.json:2`), and verify `scripts/bench-size.sh
     .tmp/size.json --check-budgets` passes.
   - Ensure `scripts/bench-report.sh` and `site/check.py` (if applicable)
     accept the new probe rows cleanly.
3. **Verify**:
   - Run `nix develop --command just test kodecs-mp4 kodecs-webrtc` (confirming
     Node scalar and `+simd128` WASM execution passes),
     `scripts/bench-size.sh .tmp/size.json --check-budgets`,
     `just rattle-package kodecs-mp4 kodecs-webrtc`, and
     `nix develop --command just ci`.

## Hosts

- linux - run Node `wasm32` parity, `scripts/bench-size.sh --check-budgets`, `just rattle-package`, and `just ci`.

## Related

- [kodecs-webrtc-trusted-publisher](/quest/m1/kodecs-webrtc-trusted-publisher.md) - publishes `kodecs-webrtc 0.1.0`
