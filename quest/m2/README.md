# After m1

## Goal

Complete advanced Rattle and AnTT adoption (`rattle-advanced-features/` —
`snek-v0.4.0` multi-root and staging retirement, `snek release` cutover,
`kodecs-srt` `Allows.antt`, `State<T>` retirement, AMF0/FLV cursor replay
proofs, and `kodecs-h265` method exports), move all remaining production Rust
logic in the 13 pure crates into cohesive native Rattle cores
(`shrink-rust-shells/`, including H.264 encoder heuristics/rate control/ME/rows,
H.265, MPEG-TS, RTMP, SRT, WebRTC, MP4, RTSP, and AEC), extract all portable
state/framing/codec/pod/layout cores out of the 9 hardware crates into native
Rattle (`hw-portable-cores/`), close near-term codec/WASM vision gaps
(`opus-perf-parity/`, `kodecs-yuv` Mitchell/Lanczos3 filters, `kodecs-h265`
decode API graduation, `kodecs-mp4`/`kodecs-webrtc` WASM execution and size
budgets), recover H.264 encoder speed, pool H.265 decoder buffers, share
H.264/H.265 level tables, align the unpublished hardware APIs and then publish the remaining hardware crates (`kodecs-videotoolbox`,
`kodecs-mediafoundation`, `kodecs-vkvideo`), and run recurring upstream syncs
on their own schedule without waiting for `m1`.

## Plan

Decided 2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Defer scheduled `cargo-mutants` Nightly mutation testing (dropping
  `nightly-mutation-testing.md` and closing `#874`) until `kodecs-h264`'s
  Rattle port settles — running ~10,200 weekly mutants
  over Rust shells actively being shrunk into Rattle is premature CI overhead
  (re-evaluate once the remaining non-Rattle FFI/shell surface stabilizes;
  rejected: keeping weekly mutation testing active now).
