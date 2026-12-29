# [M] Create kodecs-mediacodec for Android NDK H.264/H.265 hardware video

## Goal

Create a MoQ-independent `kodecs-mediacodec` workspace crate providing typed,
misuse-proof Android NDK `AMediaCodec` H.264 and H.265 hardware decoding and
encoding (`ndk` bindings gated on `target_os = "android"`, zero C headers),
extracting both the host-testable sans-IO codec state machine (`Stall` silence
budgeting, keyframe/parameter-set tracking, timestamp pairing) and the thin
Android NDK + `AHardwareBuffer` shell proven in `moq-dev/moq`'s `moq-video`
backend.

Non-goals: bundling an Android emulator into `kodecs` Linux merge-queue CI;
Android Camera2 capture; migrating `moq-video` in `moq-dev/moq` (separate
downstream PR after crates.io release).

## Plan

1. **Extract the host-testable sans-IO MediaCodec state core**:
   - Reference `moq-dev/moq`'s `rs/moq-video/src/mediacodec.rs` and
     `mediacodec/test.rs`:
     - `Stall` silence budgeting (counting native wait slices rather than
       wall-clock time so descheduled/suspended threads do not false-timeout),
     - Keyframe request tracking, timestamp <-> PTS pairing, and inline
       Annex-B parameter-set caching/prepending (reusing `kodecs-h264` and
       `kodecs-h265` parsers where useful),
     - Typed `Codec` (`H264`, `H265`), `Config` (`NonZeroU32` dimensions and
       framerate, bitrate, color metadata), `EncodedFrame`, `DecodedFrame`, and
       `Error` (no `anyhow`).
   - Keep this entire core and its exhaustive unit tests unconditional (not
     `cfg(target_os = "android")`) so Linux merge-queue `just ci` validates
     every state transition on every host.
2. **Implement the Android NDK shell (`#[cfg(target_os = "android")]`)**:
   - Reference `moq-dev/moq`'s `rs/moq-video/src/decode/backend/mediacodec.rs`
     and `encode/backend/mediacodec.rs`:
     - Safe RAII wrappers around `AMediaCodec` encoder and decoder lifecycles
       (API 26+ floor documented clearly),
     - Output drain loop driven by `Stall`, format-change handling, dynamic
       bitrate and keyframe parameter updates,
     - Zero-copy `AHardwareBuffer` / `ANativeWindow` surface interop alongside
       byte-buffer NV12/I420 fallback.
   - Keep unsafe NDK FFI strictly isolated inside private `android` modules
     with explicit `SAFETY:` comments.
3. **Wire workspace and verification**:
   - Add `kodecs-mediacodec` to workspace `Cargo.toml`, add a `[[package]]`
     entry with `release = false` in `.release-plz.toml`, and update
     `README.md` and `llms.txt`.
   - Add `#[ignore = "requires Android MediaCodec device"]` hardware round-trip
     tests under `#[cfg(target_os = "android")]`.
   - Verify `nix develop --command just ci` and `cargo package --locked` on
     Linux (and `cargo check --target aarch64-linux-android -p kodecs-mediacodec`
     if the Android target/NDK is installed on the host; otherwise note the
     Android compile/device verification gap in the PR per `AGENTS.md`).

## Hosts

- linux - run `just ci`, host-side `Stall`/state-machine tests, and `aarch64-linux-android` compile checks when available.

## Related

- [platform-hw-backends](/quest/m2/platform-hw-backends/README.md)
