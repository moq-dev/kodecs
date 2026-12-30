# Next

## Goal

Fix user-visible and downstream correctness bugs (`kodecs-h265` writer,
`kodecs-mp4` poison error, `kodecs-mpegts` mux-rate stability and PCR-only CC
handling), harden pre-release public error enums and `kodecs-webrtc` `session`
semver, eliminate CI/Nightly flakes (`mbx` `rattle-package` temp-dir race,
`demo-test` real-time deadline), and close the highest-leverage verification
and merge-queue blind spots so agents can iterate aggressively without slipping
API, footprint, 32-bit, SIMD, or differential regressions onto `main`:
mechanical `AGENTS.md` lints, diff-scoped merge-queue `semver` and `reference`
gates, full `wasm32 +simd128` parity and Nightly size-budget / browser-lab
gates, Miri over `mir2rs` scalar runtimes + 32-bit Rattle checks, x86-64 AVX2
and `kodecs-nvenc` mock fuzzing, and scheduled Nightly VA-API hardware CI.
Pure-Rust rewrites, pruning epics, and codec frontiers live in `m2`.
