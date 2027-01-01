# [S] Fix kodecs-mediacodec post-#960 parameter-set duplication and 32-bit FFI bounds

## Goal

Fix the bugs left behind by `#960`'s 533-line raw `ndk-sys` rewrite in
`kodecs-mediacodec` before its `0.1.0` crates.io publish: stop
`EncoderState::with_parameter_sets` from duplicating already-present SPS/VPS
NALs on partial parameter sets, add 32-bit `isize::MAX` slice bounds checks in
`Codec::submit`/`Codec::read`, null-guard the `on_image` callback context, and
add crate-root `#![deny(unsafe_code)]` (with scoped `#[allow(unsafe_code)]`
on `src/android/ffi.rs` and the test and fuzz modules that need it).

Non-goals: publishing `0.1.0` or running the maintainer's Pixel 8a hardware
re-verification (tracked by
[kodecs-mediacodec-trusted-publisher](/quest/m1/kodecs-mediacodec-trusted-publisher.md),
which requires this quest first); unifying unpublished hardware APIs (owned by
[align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Fix the post-`#960` `state.rs` and `ffi.rs` bugs in an immediately
  claimable `m1` quest gating `kodecs-mediacodec-trusted-publisher.md`**,
  keeping Pixel 8a re-verification on the maintainer's pre-publish checklist
  (rejected: blocking code fixes on an agent having a physical Pixel 8a).

1. **Fix duplicate parameter-set prepending while preserving dependency order (`kodecs-mediacodec/src/state.rs:302-335`)**:
   - In `EncoderState::with_parameter_sets`, when a keyframe already contains
     some required parameter sets (e.g. H.264 `[SPS, IDR]` with a cached PPS,
     or H.265 `[VPS, SPS, IDR]` with a cached PPS), **never** prepend a missing
     PPS ahead of an in-unit SPS (a fresh `kodecs-h264` parser rejects
     `[PPS, SPS, IDR]` with `Error::Missing` at `kodecs-h264/src/parser.rt:363-369`
     because `parse_pps` requires its SPS already stored).
   - Emit the merged cached and in-unit parameter sets in strict `VPS -> SPS -> PPS`
     dependency order after any leading access unit delimiter (either merging
     each missing cached set into its dependency slot around in-unit sets, or
     stripping in-unit parameter-set copies and prepending the deduplicated
     `VPS -> SPS -> PPS` block).
   - Add unit tests for partial parameter-set keyframes (H.264 SPS-only and
     PPS-only; H.265 VPS+SPS-only and PPS-only) verifying deduplicated
     `VPS -> SPS -> PPS` order **and** verifying a fresh `kodecs_h264::Parser` /
     `kodecs_h265::Parser` parses the entire emitted access unit without error.
2. **Harden `src/android/ffi.rs` bounds and callback safety**:
   - In `Codec::submit` (`src/android/ffi.rs:195-210`) and `Codec::read`
     (`src/android/ffi.rs:249-263`), check `len <= isize::MAX as usize` before
     constructing `slice::from_raw_parts(_mut)`, returning `Error::Codec` on
     overflow (matching every other hardware crate on 32-bit targets).
   - In `on_image` (`src/android/ffi.rs:425-431`), guard `context.is_null()`
     before dereferencing (matching `kodecs-videotoolbox`'s `Sink::report`).
   - Add `#![deny(unsafe_code)]` at `kodecs-mediacodec/src/lib.rs:21` with
     narrow `#[allow(unsafe_code)]` on the FFI module, `src/fuzz.rs`,
     `src/picture/test.rs`, and `src/android/test.rs`. Move
     `unsafe impl Send for RetainedImage` (`src/android.rs:254`) into `ffi.rs`.
3. **Verification**:
   - Run `nix develop --command just ci` (including `aarch64-linux-android`
     cross-check, `just miri kodecs-mediacodec`, and
     `just rattle-package kodecs-mediacodec`).
   - Note in PR `## Validation` that Pixel 8a hardware re-verification of the
     post-`#960` `ndk-sys` layer remains a pre-publish gate in
     [kodecs-mediacodec-trusted-publisher](/quest/m1/kodecs-mediacodec-trusted-publisher.md).

## Hosts

- linux - run `just ci`, `aarch64-linux-android` cross-check, `just miri kodecs-mediacodec`, and `just rattle-package kodecs-mediacodec`.

## Related

- [kodecs-mediacodec-trusted-publisher](/quest/m1/kodecs-mediacodec-trusted-publisher.md) - gated on this quest before Pixel 8a re-run and `0.1.0` publish
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - upgrades Android `kodecs-mediacodec` cross-check to `cargo clippy`
- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - `m2` hardware crate fuzz plumbing & API consistency
