# [S] Fix or fail loud on low-bitrate Intel H.265 in kodecs-mediafoundation

## Goal

Stop `kodecs-mediafoundation`'s `Encoder` from silently accepting
`Profile::H265Main` at `<= 200 kbps` on Intel MFTs and then terminating the
session with `encode asynchronously failed (0x80004005)` on the first noisy
picture (`#936`), by sizing the rate buffer with a keyframe-safe floor (or
failing loudly at open if a driver cannot support the configured bitrate).

Non-goals: loosening `Error::Ended` on real driver failures; adding runtime
fallback from hardware to software encoding.

## Plan

1. **Reproduce and size the rate buffer cleanly**:
   - Reproduce `#936` on Windows with the Intel iGPU (`Encoder::open_d3d11`,
     `Profile::H265Main`, `RateControl::Capped(200_000)`, 640x480 @ 30 fps,
     random 8x8 luma blocks), where `BUFFER_FRAMES = 3` in
     `kodecs-mediafoundation/src/policy.rs:8,66-68` produces a 2,500-byte rate
     buffer that is too small for the initial keyframe.
   - Measure the minimum rate-buffer floor on Intel H.265 (and verify NVIDIA
     H.264/H.265 behavior) across low bitrates and resolutions: prefer a clean,
     principled minimum buffer floor in `kodecs-mediafoundation/src/policy.rs`
     (e.g. accommodating a max-QP keyframe, keeping `set_bitrate` rate-buffer
     invariants consistent) if Intel encodes cleanly once the buffer is large
     enough; otherwise reject unsupported low bitrates loudly at `open` with
     `Error::Unsupported`.
2. **Tests and verification**:
   - Add unconditional portable policy unit tests in
     `kodecs-mediafoundation/src/test.rs` covering low-bitrate buffer sizing
     and `set_bitrate` interactions.
   - Add an `#[ignore = "requires Windows hardware H.265 encoder"]` hardware
     test in `kodecs-mediafoundation/tests/hardware.rs` encoding a noisy
     640x480 H.265 picture at 200 kbps and decoding it cleanly.
   - Run all ignored hardware tests on Windows (both Intel iGPU via
     `open_d3d11` and NVIDIA GPU) plus Windows `just ci` and Linux
     `nix develop --command just ci`.

## Hosts

- windows - reproduce and verify low-bitrate H.265 on Intel iGPU and NVIDIA hardware MFTs.
- linux - verify portable policy tests and `just ci`.

## Closes

- [#936](https://github.com/moq-dev/kodecs/issues/936)
