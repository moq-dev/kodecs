# After m1

## Goal

Finish the native Rattle port of `kodecs-h264` and retire Verus completely
(`rattle-port/kodecs-h264/`), complete advanced Rattle and AnTT adoption across
our native-Rattle crates (`rattle-advanced-features/` — zero-alloc/OOM-free
`Allows.antt`, verified SIMD/SWAR/CRC scanning, proof hygiene, and the
`snek-v0.3.0` pin bump), expand permanent native + `wasm32 +simd128` footprint
and benchmark coverage (`bench-size-audio-and-wasm.md`,
`refresh-benchmarks-report.md`), own the remaining platform and cross-vendor
hardware video backends in `VISION.md` (`platform-hw-backends/` —
`kodecs-videotoolbox`, `kodecs-mediafoundation`, `kodecs-vkvideo`,
`kodecs-mediacodec`), build clean-room native-Rattle `kodecs-webrtc` with
shared zero-copy pre-SRTP fanout (`kodecs-webrtc/`), and run recurring upstream
syncs on their own schedule without waiting for `m1`.
