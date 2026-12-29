# After m1

## Goal

Finish the native Rattle port of `kodecs-h264` and retire Verus completely
(`rattle-port/kodecs-h264/`), complete advanced Rattle and AnTT adoption
(`rattle-advanced-features/` — zero-alloc/OOM-free `Allows.antt`, verified
SIMD/SWAR/CRC scanning, proof hygiene, and the `snek-v0.3.0` pin bump), prune
dual Rattle layouts (`unify-rattle-crate-layout.md`), legacy compat crutches
(`delete-compat-crutches.md`), demo `mp4box`
(`demo-replace-mp4box-with-kodecs-mp4.md`), and fat unproven Rust shells
(`shrink-rust-shells/`), add scheduled Nightly mutation testing
(`nightly-mutation-testing.md`), refresh `BENCHMARKS.md`
(`refresh-benchmarks-report.md`), own the remaining platform and cross-vendor
hardware video backends (`platform-hw-backends/`), build clean-room
native-Rattle `kodecs-webrtc` (`kodecs-webrtc/`), push the post-Rattle codec
frontier (`h264-beat-x264-live/`, `h265-software-decoder/`,
`opus-perf-parity/`), and run recurring upstream syncs on their own schedule
without waiting for `m1`.
