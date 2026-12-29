# [S] Stop Rattle build scripts from busting caches on PATH and Rust shell edits

## Goal

Editing a Rust shell file (`.rs`) or switching dev shells/worktrees (changing
`PATH`) no longer re-triggers Rattle MIR translation (`just/rattle.py emit`) in
any workspace crate's `build.rs`, keeping Cargo and `mbx` build-script caches
warm across edits and concurrent agent worktrees while still re-running on any
top-level or nested `.rt` source edit.

Non-goals: changing `just/rattle.py` staging behavior (covered by
[rattle-gate-and-packaging.md](/quest/m1/ci-concurrency/rattle-gate-and-packaging.md))
or altering crates.io materialized package validation.

## Plan

Audit findings (2026-12-28):

- 8 of 13 Rattle `build.rs` files emit `cargo::rerun-if-env-changed=PATH`:
  `kodecs-aec/build.rs`, `kodecs-h264/build.rs`, `kodecs-mpegts/build.rs`,
  `kodecs-opus/build.rs`, `kodecs-rtmp/build.rs`, `kodecs-rtsp/build.rs`,
  `kodecs-srt/build.rs`, and `rattle/kodecs_h265/build.rs`. Because `.direnv/bin`
  puts each worktree's path on `PATH` and `flake.nix` constructs distinct
  `PATH`s per shell (`.#default`, `.#reference-build`, `.#nightly`,
  `.#release`), every shell switch or cross-worktree reuse invalidates all 8
  build scripts. The pinned `snek` version is already tracked via
  `../snek.toml` (and `nix/snek-*.json` via the flake).
- 10 of 13 Rattle `build.rs` files emit `cargo::rerun-if-changed=src` instead
  of tracking only `.rt` files (despite `kodecs-srt/build.rs` explicitly
  noting that watching all of `src` re-translates on every edit to the Rust
  shell): `kodecs-aac`, `kodecs-aec`, `kodecs-flv`, `kodecs-mp4`,
  `kodecs-mpegts`, `kodecs-opus`, `kodecs-rtmp`, `kodecs-rtsp`,
  `rattle/kodecs_h265`, and `rattle/kodecs_yuv`.
- Note: `kodecs-h264/build.rs` and `kodecs-srt/build.rs` currently walk only
  the top level of `src/` (`fs::read_dir("src")`), whereas crates such as
  `kodecs-opus` keep `.rt` files in nested subdirectories (`src/celt/`,
  `src/opus/`, `src/silk/`). A top-level-only scan would miss nested `.rt`
  edits.

### Implementation steps

1. Remove `println!("cargo::rerun-if-env-changed=PATH");` (and the `PATH`
   walk looking up `snek` in `rattle/kodecs_h265/build.rs`) from all 8 Rattle
   `build.rs` files; watch `../snek.toml` and `../just/rattle.py` consistently
   instead.
2. Replace `cargo::rerun-if-changed=src` across all 10 remaining Rattle
   `build.rs` files (and upgrade `kodecs-h264/build.rs` and `kodecs-srt/build.rs`
   for consistency) with a recursive directory walk under `src/` that emits
   `cargo::rerun-if-changed` for every `.rt` (and `.antt`, if any) file in
   `src/` and all nested subdirectories, while keeping `snek.toml`, `mir/`,
   `proofs/`, `specs/`, and any sibling Rattle deps (such as `../rbsp`)
   watched.
3. Verify:
   - Editing a `.rs` file in a Rattle crate or invoking Cargo with a modified
     `PATH` does not re-execute `just/rattle.py emit`.
   - Editing a nested `.rt` file (specifically a nested `kodecs-opus` file such
     as `kodecs-opus/src/celt/bands.rt`), as well as `snek.toml` or `mir/`,
     *does* re-trigger `build.rs` translation.
   - Run `just ci`.

## Hosts

- linux - `just ci` and Rattle translation checks run on Linux

## Related

- [rattle-gate-and-packaging.md](/quest/m1/ci-concurrency/rattle-gate-and-packaging.md) - complementary `just/rattle.py` emit staging and gate optimizations
