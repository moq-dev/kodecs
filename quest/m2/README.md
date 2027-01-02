# After m1

## Goal

Complete advanced Rattle and AnTT adoption (`rattle-advanced-features/` —
`snek-v0.4.0` multi-root + staging retirement + `#1008` `wasm32 +simd128` guard
+ `--stale` proving, `snek release` cutover, `kodecs-srt` `Allows.antt`, and
`State<T>` retirement), move remaining production Rust logic across the pure
crates into cohesive native Rattle cores (`shrink-rust-shells/`, including
H.264 decoder/encoder heuristics/rate control/ME/rows, H.265, MPEG-TS, RTMP,
SRT, and WebRTC), extract remaining portable state/framing/codec/pod/layout
cores out of the hardware crates into native Rattle (`hw-portable-cores/`),
close near-term codec/WASM/API vision gaps (`opus-perf-parity/`,
`physics-limits/` across `rbsp`/H.264/H.265/YUV/AEC/AAC/WebRTC/containers/
hardware pipelines, `kodecs-h265` borrow/strict-`Units` cleanup and decode API
graduation, H.26x slim `lib.rt`, RTMP AMF0 replay and client receive recovery,
hardware video API convergence across all 6 video crates, `kodecs-yuv` BGR/UYVY
formats, `kodecs-mp4`/`kodecs-webrtc` WASM execution and size budgets), recover
H.264 encoder speed, pool H.265 decoder buffers, share H.264/H.265 level tables,
and run recurring upstream syncs on their own schedule without waiting for `m1`.

## Plan

Decided 2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Defer scheduled `cargo-mutants` Nightly mutation testing (dropping
  `nightly-mutation-testing.md` and closing `#874`) until `kodecs-h264`'s
  Rattle port settles — running ~10,200 weekly mutants
  over Rust shells actively being shrunk into Rattle is premature CI overhead
  (re-evaluate once the remaining non-Rattle FFI/shell surface stabilizes;
  rejected: keeping weekly mutation testing active now).
