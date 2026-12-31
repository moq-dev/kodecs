# [S] Link and verify kodecs-mediacodec on real Android NDK and hardware

## Goal

Link `kodecs-mediacodec` (`#850`) against the Android NDK (`aarch64-linux-android`)
and execute its ignored H.264/H.265 encode, decode, `AHardwareBuffer` zero-copy,
and `set_bitrate` round-trip device tests on a real Android device or emulator,
fixing any NDK binding or driver quirks discovered before removing
`release = false` in `.release-plz.toml`.

Non-goals: publishing `kodecs-mediacodec` to crates.io before real Android
execution passes; adding Android hardware CI runners in this quest.

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` 24h audit):

- ✅ Keep `kodecs-mediacodec` (`#850`) parked with `release = false` until it
  is linked with the Android NDK and verified on real Android hardware or an
  emulator, leaving `AGENTS.md` hardware-merge rules unchanged so offline-tested
  hardware crates like `#932` (`kodecs-vkvideo`) are not blocked (rejected:
  reverting `#850`; changing `AGENTS.md` to forbid merging hardware crates
  without real hardware runs).

1. **Link and run on Android**:
   - Build and link `kodecs-mediacodec`'s test binary for
     `aarch64-linux-android` with the Android NDK linker (API 26+).
   - Push and run the ignored device tests in `kodecs-mediacodec/src/android/test.rs`
     on a real Android device (or API 26+ Android emulator with MediaCodec),
     verifying H.264 and H.265 encode/decode round-trips, `AHardwareBuffer`
     zero-copy output, `Error::Full` slot exhaustion/recovery, `finish` drain,
     and live `set_bitrate`.
2. **Fix observed NDK/driver quirks and evaluate bitstream sharing**:
   - Fix any unsafe FFI, stride/alignment, `max-input-size`, parameter-set, or
     interlaced/codec-quirk issues uncovered on real Android drivers (as
     Windows hardware testing uncovered in `kodecs-mediafoundation` `#928`/`#929`).
   - Evaluate whether `kodecs-mediacodec` should depend on `kodecs-h264` /
     `kodecs-h265` for NAL/parameter-set inspection instead of ad-hoc byte
     scanning, and update `kodecs-mediacodec/README.md` with verified devices
     and API levels.
3. **Verification**:
   - Record exact Android device/emulator model, API level, NDK version, and
     passing test output in PR `## Validation`.
   - Run `nix develop --command just ci`, `cargo clippy --target aarch64-linux-android --all-targets -- -D warnings`, and `cargo package --locked -p kodecs-mediacodec`.

## Waiting

- Maintainer (action): provide access to an Android NDK toolchain and an API 26+ Android device or emulator (or run the `aarch64-linux-android` device tests locally) so `kodecs-mediacodec/src/android.rs` can be linked and executed on real MediaCodec drivers; verify by running `cargo test --target aarch64-linux-android -p kodecs-mediacodec -- --ignored` on the device/emulator.

## Related

- [platform-hw-backends](/quest/m2/platform-hw-backends/README.md)
