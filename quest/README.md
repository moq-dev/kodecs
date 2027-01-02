# kodecs questline

## Goal

Keep kodecs's crates proven, fast, misuse-proof, and current with their
upstream sources, each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing (including Nightly
reliability `#1003`), and fixes that cannot wait.
m1 holds immediate correctness, live-streaming performance, soundness/OOM
hardening, and verification gates: H.264 decode speed recovery and `swole sim`
bench split, `swole v0.5.0`, `kodecs-h265` zero-alloc `peek_id` and
`Vui::hrd_parameters` removal, hardware/protocol/audio/YUV soundness and OOM
follow-ups (`alsa`, `mediafoundation`, `videotoolbox`, `vkvideo`, `rtsp`, `aec`,
`mp4`, `srt`, `yuv`), doctest target isolation (`#1052`), cross-pin `just bench`
(`#1031`), and CI cost/tiering/invariants hardening.
m2 holds adopting advanced Rattle and AnTT capabilities
(`rattle-advanced-features/` — `snek-v0.4.0` multi-root + `wasm32 +simd128`
lshr guard `#1008` + `--stale` proving, `snek release`, `kodecs-srt`
`Allows.antt`, `State<T>` retirement), moving remaining non-trivial Rust logic
across the pure crates into native Rattle (`shrink-rust-shells/`, including
H.264 decoder/encoder heuristics, H.265, MPEG-TS, RTMP, SRT, and WebRTC),
extracting remaining portable state/framing/codec logic out of the hardware
crates into proven `.rt` cores (`hw-portable-cores/`), pushing codec
quality/WASM/perf frontiers (`opus-perf-parity/`, `physics-limits/`,
`kodecs-h265` borrow/strict-`Units` cleanup and decode graduation, H.26x slim
`lib.rt`, RTMP AMF0/receive recovery, hardware video API convergence, YUV
BGR/UYVY, `mp4`/`webrtc` WASM budgets), and recurring upstream syncs.
m3 holds ready-to-design hardware codec expansions (`kodecs-nvenc` AV1 encode,
`kodecs-vkvideo` H.264/H.265 decode) and the full Rust-retirement milestones
gated on upstream `kixel-ai/rattle` and `kixel-ai/snek` capabilities: retiring
remaining thin Rust crate shells, crypto/DTLS over `kixel-ai/rind`, and
`wasm-bindgen` web demos via `snek js` (`retire-rust-shells/`), rewriting all
9 hardware/OS driver bindings into pure native Rattle zero-header FFI
published via `snek`/`mir2rs` (`hw-rattle-drivers/`), and migrating the 6
harness/reference crates, 66+ fuzz targets, `klaw` models, and `swole`
benchmarks to native Rattle (`rattle-harnesses-and-fuzz/`). Unshaped
multi-crate `VISION.md` pillars (non-Linux audio/capture backends, AV1/VP9
software decoders, direct `mir2llvm` C-ABI FFI distribution) stay out of
`quest/` until dedicated `/quest-brainstorm` sessions design them.
All pure-Rust crates run on native Rattle cores per `AGENTS.md`. Kodecs owns
reusable crate changes and publishing; MoQ owns downstream adoption in its
[quest tree](https://github.com/moq-dev/moq/tree/main/quest).
