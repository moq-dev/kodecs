# [S] Drop tracing-attributes and remove thiserror from single-error crates

## Goal

Remove the unused `tracing-attributes` proc-macro across the workspace (`kodecs-mpegts`, `kodecs-srt`, `kodecs-vaapi`) and remove `thiserror` from the 1–2 error crates (`kodecs-h264`, `kodecs-opus`, `kodecs-h265`, `kodecs-alsa`, `kodecs-h264-harness`, `kodecs-mpegts`) so `kodecs-h264` and `kodecs-opus` have zero external dependencies and `kodecs-alsa`, `kodecs-h265`, and `kodecs-mpegts` compile with zero proc-macros—preserving exact public error types, `Display` output, `Error::source()`, and `From` impls.

Non-goals: removing `thiserror` from multi-error crates (`kodecs-rtmp`, `kodecs-srt`, `kodecs-vaapi`, `kodecs-nvenc`), or changing any error variant or message text.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` dependency audit):

- ✅ Remove `thiserror` from 1–2 error crates (`kodecs-h264`, `kodecs-opus`, `kodecs-h265`, `kodecs-alsa`, `kodecs-h264-harness`, `kodecs-mpegts`) and keep `thiserror` in multi-error crates (`kodecs-rtmp`, `kodecs-srt`, `kodecs-vaapi`, `kodecs-nvenc`) (rejected: workspace-wide removal across all 10 crates; keeping `thiserror` everywhere).

Implementation:

1. **Trim `tracing` default features (`attributes`)**:
   - Zero call sites use `#[tracing::instrument]` across the repository.
   - Change `tracing = "0.1"` to `tracing = { version = "0.1", default-features = false, features = ["std"] }` in `kodecs-mpegts/Cargo.toml:28`, `kodecs-srt/Cargo.toml:40`, and `kodecs-vaapi/Cargo.toml:33`.
   - Confirm `tracing-attributes` disappears from `Cargo.lock`.
2. **Replace `thiserror` with concise manual `fmt::Display` + `std::error::Error` impls**:
   - `kodecs-h264/Cargo.toml:27` & `kodecs-h264/src/syntax/bits.rs:12`: 1 fieldless 12-variant enum (`Error`). Implement `Display` + `std::error::Error` (gated under `#[cfg(not(verus_keep_ghost))]` if Verus requires it) and delete the 13 `#[cfg_attr(not(verus_keep_ghost), ...)]` attributes. Makes `kodecs-h264` a zero-dependency crate.
   - `kodecs-opus/Cargo.toml:21` & `kodecs-opus/src/safe/error.rs:2`: 1 fieldless 7-variant `Copy` enum (`Error`). Makes `kodecs-opus` a zero-dependency crate.
   - `kodecs-h265/Cargo.toml:18` & `kodecs-h265/src/error.rs:2`: 1 enum (`Error`), removing all proc-macros from `kodecs-h265`.
   - `kodecs-alsa/Cargo.toml:14` & `kodecs-alsa/src/loader.rs:8`: 1 single-field struct (`LoadError`), matching `kodecs-alsa/src/error.rs`'s existing handwritten `Display`/`Error` impl; cuts transitive deps from 11 to 5 and removes all proc-macros.
   - `kodecs-h264-harness/Cargo.toml:15` & `kodecs-h264-harness/src/error.rs:4`: 1 enum (`Error`), preserving `From<kodecs_h264::Error>` and `Error::source()` for `Bitstream`, `Io`, and `Zip`.
   - `kodecs-mpegts/Cargo.toml:27`, `kodecs-mpegts/src/error.rs:2`, `kodecs-mpegts/src/schedule.rs:20`: 2 enums (`Error`, `schedule::Error`), leaving `kodecs-mpegts` with zero proc-macros in normal builds alongside step 1.
3. **Verification**:
   - Run `nix develop --command just ci` (including Linux Verus `just verify` on `kodecs-h264/src/syntax/bits.rs`) and `nix develop --command just semver`.
   - Verify `cargo tree -p kodecs-h264 --no-dev-dependencies` and `cargo tree -p kodecs-opus --no-dev-dependencies` report zero external crates, and `cargo tree -i tracing-attributes` is empty.

## Hosts

- linux - verify Verus proofs on `kodecs-h264/src/syntax/bits.rs` and Linux-only `kodecs-alsa`/`kodecs-vaapi`

## Related

- [Zero-alloc H.264 slice headers & VA-API single-scan](/quest/m1/h264-streaming-slice-header.md) - also edits `kodecs-h264/src/syntax/bits.rs`
- [Cache half-pel reference planes, reuse complexity ME, and use a 64-bit BitWriter in kodecs-h264](/quest/m1/kodecs-h264-encoder-speed.md) - also edits `kodecs-h264/src/syntax/bits.rs`
- [Expose structured error causes in kodecs-mpegts and kodecs-rtmp](/quest/m2/ingest-error-taxonomy.md) - also edits `kodecs-mpegts/src/error.rs`
- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - drops `kodecs-h265`'s remaining `kodecs-h264` dependency
