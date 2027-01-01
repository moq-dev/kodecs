# kodecs questline

## Goal

Keep kodecs's crates proven, fast, misuse-proof, and current with their
upstream sources, each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds immediate correctness, live-streaming quality/performance, and
verification gates: H.264 live rate-control burst/overshoot and decode speed
recovery, fail-closed MIR/materialized-Rust freshness, `swole v0.5.0`,
`kodecs-h264/src/lib.rt`, audit-driven partial reverts and soundness fixes, CI
cost, and first publishes (`kodecs-mediacodec`, `kodecs-webrtc`) once the fixes
they require land.
m2 holds adopting advanced Rattle and AnTT capabilities
(`rattle-advanced-features/` — `snek-v0.4.0` multi-root, `snek release`,
`kodecs-srt` `Allows.antt`, `State<T>` retirement, AMF0/FLV replay proofs,
H.265 method exports), shrinking remaining fat Rust shells
(`shrink-rust-shells/`), pushing codec quality/WASM/perf frontiers
(`opus-perf-parity/`, `kodecs-yuv` filters, `kodecs-h265` decode graduation,
`mp4`/`webrtc` WASM budgets), remaining hardware `0.1.0` publishes, and
recurring upstream syncs.
m3 holds ready-to-design hardware codec expansions (`kodecs-nvenc` AV1 encode,
`kodecs-vkvideo` H.264/H.265 decode). Unshaped multi-crate `VISION.md` pillars
(non-Linux audio/capture backends, AV1/VP9 software decoders, `mir2llvm` C-ABI
FFI) stay out of `quest/` until dedicated `/quest-brainstorm` sessions design
them.
All pure-Rust crates run on native Rattle cores per `AGENTS.md`. Kodecs owns
reusable crate changes and publishing; MoQ owns downstream adoption in its
[quest tree](https://github.com/moq-dev/moq/tree/main/quest).
