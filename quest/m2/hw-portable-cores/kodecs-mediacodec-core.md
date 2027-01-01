# [S] Port kodecs-mediacodec portable state machine and picture layout arithmetic into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-mediacodec` (`state.rs` 342 LOC
sans-IO encoder/decoder state machine, `picture.rs` 300 LOC stride/slice-height/
plane arithmetic, plus config/framing validation in `encode.rs`, `decode.rs`,
and `lib.rs`) into a proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only
the thin Android NDK `AMediaCodec`/`AHardwareBuffer` shell in `android/*` for
[mediacodec-driver](/quest/m3/hw-rattle-drivers/mediacodec-driver.md).

Non-goals: rewriting `android.rs` and `android/ffi.rs` NDK calls (owned by
[mediacodec-driver](/quest/m3/hw-rattle-drivers/mediacodec-driver.md));
breaking `aarch64-linux-android` cross-compilation.

## Plan

1. **Add `kodecs-mediacodec` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port `state.rs` (codec session lifecycle, CSD/Annex-B buffering, EOS/drain
     state transitions), `picture.rs` (I420/NV12 stride, slice-height, crop,
     and checked plane bounds arithmetic), and config validation into `.rt`.
   - Update `quest.toml` so `rattle`, `rattle-package`, and `miri-mediacodec`
     cover the `.rt` core and verify `aarch64-linux-android` cross-check.
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-mediacodec/mir/`
     records.
   - Run `nix develop --command just ci`, `just miri kodecs-mediacodec`, and
     `just rattle-package kodecs-mediacodec`.

## Hosts

- linux - run `just rattle-prove`, `just ci` (including `aarch64-linux-android` clippy), `just miri kodecs-mediacodec`, and `just rattle-package kodecs-mediacodec`.

## Required

- [h264-library-entry](/quest/m1/h264-library-entry.md) - provides `kodecs-h264/src/lib.rt` needed by H.264 framing in `.rt`
- [mediacodec-post-960-fixes](/quest/m1/mediacodec-post-960-fixes.md) - lands `m1` fixes in `kodecs-mediacodec` first
- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - settles pre-0.1.0 API conventions first

## Related

- [mediacodec-driver](/quest/m3/hw-rattle-drivers/mediacodec-driver.md) - Phase 2 rewrite of `android/*` into Rattle + C NDK shim
- [kodecs-mediacodec-trusted-publisher](/quest/m1/kodecs-mediacodec-trusted-publisher.md) - `0.1.0` publish
