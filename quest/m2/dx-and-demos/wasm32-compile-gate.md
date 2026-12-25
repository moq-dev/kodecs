# [S] Gate wasm32-unknown-unknown compilation for pure-Rust codecs

## Goal

Add the `wasm32-unknown-unknown` target to `flake.nix`'s `rust-toolchain` and gate `cargo check --target wasm32-unknown-unknown` inside `just clippy` for the pure-Rust WASM-clean codecs (`kodecs-h264` across syntax/decode/default features, `kodecs-opus`, and `kodecs-h265`) so browser/WASM consumers (including `moq-dev/moq`'s `quest/0.24/replace-libav-with-kodecs-wasm.md` and the `kodecs` browser demo) never hit silent target regressions.

Non-goals: breaking `kodecs-mpegts::demux::Arrival`'s `std::time::Instant` API for browsers, adding `wasm-bindgen` to any published crate, changing `rust-toolchain.toml` (must keep matching `moq-dev/moq` for shared `mbx` caching), or adding WASM `simd128` kernels in this quest.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` — delegated):

- ✅ Gate `wasm32-unknown-unknown` compilation in `just clippy` (diff-scoped via `$QUEST_UNITS`) for `kodecs-h264`, `kodecs-opus`, and `kodecs-h265` via a `flake.nix` `rust-toolchain` target override while keeping `rust-toolchain.toml` untouched, dropping the breaking `kodecs-mpegts` clock refactor and leaving `kodecs-srt`/`kodecs-rtmp` until `/quest/m2/dep-trim/srt-and-rtmp-deps.md` removes default `rand`/`getrandom` (rejected: breaking `kodecs-mpegts::demux::Arrival`; adding a separate Nightly-only WASM workflow).

Implementation:

1. **Add `wasm32-unknown-unknown` target in `flake.nix`**:
   - Override `rust-toolchain` in `flake.nix:60` (preserving `rust-toolchain.toml` unchanged) to include `"wasm32-unknown-unknown"` in `targets` (merging cleanly with `"x86_64-pc-windows-gnu"` if `/quest/m1/dev-shell-verus-and-platforms.md` lands first).
   - Confirm `nix develop --command rustc --print target-libdir --target wasm32-unknown-unknown` resolves cleanly and confirm host-target `mbx` builds stay cached.
2. **Add diff-scoped `wasm32-unknown-unknown` checks in `just clippy` (`justfile:166-195`)**:
   - On shells where `wasm32-unknown-unknown` stdlib is present (i.e. Unix Nix dev shells; gracefully skipped on Windows Git Bash where `rust-toolchain.toml` stays minimal), run `cargo check --target wasm32-unknown-unknown --locked` for whichever of the WASM-clean crates `$QUEST_UNITS` selects (or all three when none are named):
     - `kodecs-h264` with `--no-default-features`, `--no-default-features --features decode`, and default features (`decode` + `encode`).
     - `kodecs-opus` with default features.
     - `kodecs-h265` with default features.
   - Fix any target-specific compile warnings or errors discovered (expected clean: all three depend only on `thiserror`, `kodecs-h264` falls back to `Set::Portable` in `src/decode/mc.rs:897`, and `src/encode/rows.rs:177-186` keeps `workers.len() == 1` by default and breaks on `spawn_scoped` error).
   - Add a brief comment in `justfile` noting `kodecs-srt` and `kodecs-rtmp` can join once `/quest/m2/dep-trim/srt-and-rtmp-deps.md` drops `getrandom`, and `kodecs-aac` (`#556`) once added.
3. **Verification**:
   - Run `nix develop --command just clippy kodecs-h264 kodecs-opus kodecs-h265` and confirm every feature matrix checks cleanly on `wasm32-unknown-unknown`.
   - Run `nix develop --command just ci` and report the added wall time in PR `## Validation`.

## Hosts

- linux - verify `flake.nix` devShell evaluation and Linux merge-queue `just ci`

## Related

- [Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - also adds a cross target to `rust-toolchain` in `flake.nix` and `just clippy`
- [Deduplicate flake.lock inputs and move release tools out of shared dev-shell](/quest/m2/dep-trim/nix-flake-and-shells.md) - sibling `flake.nix` edit
- [Remove replaceable dependencies and trim rand, sha1, and proptest in kodecs-srt and kodecs-rtmp](/quest/m2/dep-trim/srt-and-rtmp-deps.md) - unblocks adding `kodecs-srt` and `kodecs-rtmp` to this WASM gate
- [Drop tracing-attributes and remove thiserror from single-error crates](/quest/m2/dep-trim/proc-macros-and-thiserror.md) - makes `kodecs-h264` and `kodecs-opus` zero-dependency WASM builds
- [#556](https://github.com/moq-dev/kodecs/issues/556) - future `kodecs-aac` crate designed for this same `wasm32` target and `moq-dev/moq`'s `quest/0.24/replace-libav-with-kodecs-wasm.md`
