# [S] Add Android/Apple CI cross-checks, MediaFoundation rattle-package, and lint hardening

## Goal

Close four CI and mechanical-gate blind spots so platform FFI and pure-crate
regressions cannot slip onto `main`: compile-check `kodecs-mediacodec`
(`aarch64-linux-android`) and `kodecs-videotoolbox` (`aarch64-apple-darwin`) on
Linux in the merge queue plus add a Nightly macOS job for `kodecs-videotoolbox`
clippy/tests; remove `kodecs-mediafoundation` from `[tests.rattle-package]`
exclusions in `quest.toml` so merge-queue packaging matches `release.yml`;
extend `just/invariants.py`'s no-`unsafe` check to all `.rs` files in pure
crates (not only `/src/`); isolate `kodecs-rtmp`'s fuzz counting allocator; and
add `kodecs-flv/tests/fuzz.rs` regression replay.

Non-goals: running Android hardware tests in GitHub Actions (stays device-only,
with the gap explicitly documented); adding a `kodecs-vkvideo` GPU runner
workflow.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Run both Linux merge-queue cross-checks (`cargo check --lib` on
  `aarch64-linux-android` and `aarch64-apple-darwin` when `kodecs-mediacodec`
  or `kodecs-videotoolbox` is touched, matching `x86_64-pc-windows-gnu`) AND a
  Nightly macOS job for `kodecs-videotoolbox` clippy and tests, landing this
  before the VideoToolbox/MediaCodec UB quests so they get CI coverage
  immediately (rejected: Nightly-only checks, which leave Android/Apple
  compilation blind on the merge queue).

1. **Add Android & Apple `cargo check --lib` to the Linux merge queue (`flake.nix`, `just/gate.just:248-267`)**:
   - Add `aarch64-linux-android` and `aarch64-apple-darwin` std targets to the
     Nix dev-shell Rust toolchain (alongside existing `x86_64-pc-windows-gnu`
     and `wasm32-unknown-unknown`).
   - In `just clippy` (when `kodecs-mediacodec` or `kodecs-videotoolbox` is in
     `$QUEST_UNITS`), run `cargo check --lib --target aarch64-linux-android -p
     kodecs-mediacodec` and `cargo check --lib --target aarch64-apple-darwin -p
     kodecs-videotoolbox` (verifying `check --lib` needs no NDK or Xcode SDK;
     if `objc2-*` requires macOS SDK headers, fall back to Nightly macOS for
     Apple while keeping `aarch64-linux-android` in the Linux queue).
2. **Add a Nightly macOS job for `kodecs-videotoolbox` (`.github/workflows/nightly.yml`)**:
   - Add a `macos` job running clippy and portable unit tests for
     `kodecs-videotoolbox` (and live hardware tests only if the runner exposes
     Apple Silicon VideoToolbox, failing loud or noting the gap per `AGENTS.md`
     if hosted macOS lacks HW encode). Document Android's device-only runtime
     test gap in `kodecs-mediacodec/README.md`.
3. **Fix `quest.toml` `[tests.rattle-package]` mismatch (`quest.toml:71-80`)**:
   - Remove `"kodecs-mediafoundation"` from
     `[tests.rattle-package].exclude_units` now that `kodecs-mediafoundation`
     depends on `kodecs-h265` (`#947`) and `.github/workflows/release.yml:112`
     already packages and tests it on `main`.
4. **Harden `just/invariants.py`, `kodecs-rtmp` `unsafe` gate, and `kodecs-flv` fuzz replay**:
   - Update `just/invariants.py:190-198` so the no-handwritten-`unsafe` check
     scans all `.rs` files in pure crates (`tests/`, `examples/`, `benches/`,
     `build.rs`), not only paths containing `/src/`.
   - Remove `kodecs-rtmp/src/lib.rs:39`'s crate-wide `#[cfg_attr(not(feature =
     "fuzz"), deny(unsafe_code))]` relaxation by keeping `#![deny(unsafe_code)]`
     unconditional at crate root and confining `#[allow(unsafe_code)]` strictly
     to `amf0/allocation.rs`.
   - Add `kodecs-flv/tests/fuzz.rs` replaying the corpus/regressions for
     `flv_demux`, `flv_media`, and `flv_script` (matching `mp4`, `mpegts`,
     `rtsp`, and `webrtc`).
5. **Verification**:
   - Run `nix develop --command just ci` (verifying `just lint`, `just clippy`
     with the new cross-checks, and `just rattle-package kodecs-mediafoundation`).

## Hosts

- linux - update `flake.nix`/`just/gate.just`/`quest.toml`/`just/invariants.py` and run `just ci`.
- macos - verify `kodecs-videotoolbox` clippy and tests match the new Nightly macOS job.

## Related

- [videotoolbox-callback-safety-and-decoder-fixes](/quest/m1/videotoolbox-callback-safety-and-decoder-fixes.md) - benefits from Apple CI cross-check and Nightly macOS job
- [mediacodec-listener-ub-and-state-fixes](/quest/m1/mediacodec-listener-ub-and-state-fixes.md) - benefits from Android CI cross-check
