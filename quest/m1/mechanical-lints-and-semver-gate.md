# [S] Enforce AGENTS.md invariants mechanically in just lint and gate diff-scoped semver in just ci

## Goal

Turn prose invariants in `AGENTS.md` into mechanical `just lint` checks—Rattle
`#![total]`/`#![never_panics]`/zero-`unsafe` `.rt` enforcement, a shrinking
`specs/Allows.antt` allowlist, a shrinking non-FFI handwritten `unsafe`
allowlist, zero `moq-*`/`hang*` Cargo dependencies, and zero bare `#[ignore]`
without `"requires ..."`—and add diff-scoped `cargo-semver-checks` to Linux
`just ci` so accidental public API and `RefUnwindSafe` regressions (like
`#831`) fail in the merge queue before landing on `main`.

Non-goals: eliminating the last handwritten SIMD `unsafe` in
`kodecs-h264/src/encode/kernels.rs` (owned by
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)); adding
`specs/Allows.antt` to the remaining uncertified crates (owned by
[allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md),
[srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md),
and [shrink-rust-shells](/quest/m2/shrink-rust-shells/kodecs-mpegts.md));
changing `just/nightly.just`'s full-workspace `just semver` semantics on
breaking-commit detection.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Enforce `AGENTS.md` invariants mechanically in `just lint` with explicit
  shrinking allowlists where migrations are still in flight, and run
  diff-scoped `cargo-semver-checks` inside merge-queue `just ci` so
  `RefUnwindSafe` and public API breaks block merge rather than waiting for
  Nightly (rejected: keeping those rules prose-only; leaving `cargo-semver-checks`
  exclusively in Nightly).

1. **Add mechanical `AGENTS.md` checks to `just lint` (`just/gate.just` `lint` recipe at `:115`)**:
   - **Rattle `.rt` invariants**: for every directory with a crate `snek.toml`
     (excluding root `snek.toml`), verify its entry `.rt` (`src/main.rt` and
     `src/lib.rt` if present) declares `#![total]` and `#![never_panics]`, and
     reject any `\bunsafe\b` token in `**/*.rt`.
   - **Shrinking `specs/Allows.antt` allowlist**: verify every crate `snek.toml`
     has a sibling `specs/Allows.antt` unless listed in an explicit shrinking
     allowlist (currently only crates whose certification quests have not yet
     landed—prune entries as PR `#821`, `srt-fallible-alloc`, and `mpegts` land
     so no new Rattle crate can land without `specs/Allows.antt`).
   - **Shrinking non-FFI handwritten `unsafe` allowlist**: scan `src/**/*.rs`
     across all non-FFI, non-harness workspace crates (everything except
     `kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi`,
     `kodecs-nvenc`, `kodecs-videotoolbox`, `kodecs-mediafoundation`,
     `kodecs-vkvideo`, `kodecs-mediacodec`, `*-harness`, `*-reference`) and
     fail on any `unsafe` code outside comments/strings unless the path is in an
     explicit shrinking allowlist (today only
     `kodecs-h264/src/encode/kernels.rs` and test-only
     `kodecs-rtmp/src/amf0/allocation.rs`). Also add `#![deny(unsafe_code)]` /
     per-module `#[forbid(unsafe_code)]` consistency check where practical.
   - **MoQ independence**: fail if any workspace `Cargo.toml` declares a
     dependency named `moq-*` or `hang*`.
   - **Ignore annotations**: fail if any `.rs` file has `#[ignore]` (or
     `#[ignore = "..."]`) without `"requires "` (currently 0 violations across
     the repo).
2. **Wire diff-scoped `semver` into merge-queue `just ci`**:
   - Parameterize `just/nightly.just:103`'s `semver` recipe (e.g.,
     `semver *crates`) so passing crate names checks only those published crates
     (skipping unpublished crates, harnesses, and `.release-plz.toml`
     `release = false` crates), preserving the exact breaking-commit (`!:` /
     `BREAKING CHANGE:`) warning vs error rule and full-workspace default when
     called with no args.
   - Move the `semver` recipe into `just/gate.just` (already in `quest.toml`'s
     `invalidate_all`) or add `just/nightly.just` to `[tests.semver].inputs` /
     `invalidate_all`, so a PR that edits the `semver` recipe always triggers
     the gate.
   - Add `[tests.semver]` (`tier = "gate"`, `os = ["linux"]`,
     `dev_shell = "release"`, `workspace = "cargo"`, `cache = false` since it
     queries crates.io baselines, `exclude_units = ["kodecs-h264-reference"]`,
     `run = "just semver $QUEST_UNITS"`) in `quest.toml`. Ensure crates.io
     baseline lookup degrades cleanly only when offline (never silently skipping
     on Linux CI/queue where network or cached index exists; confirm queue
     runner network access to crates.io index or document/cache if sandboxed).
3. **Verification**:
   - Negative-test each new `just lint` guard temporarily (confirming non-zero
     exit on missing `#![total]`, new `unsafe`, bare `#[ignore]`, `moq-*` dep,
     or missing `specs/Allows.antt`).
   - Run `nix develop --command just lint`, `nix develop --command just semver`,
     and `nix develop --command just ci --all` on Linux.

## Hosts

- linux - run `just lint`, `just semver`, and full `just ci --all` (editing `just/gate.just` and `quest.toml` invalidates the full gate).

## Related

- [rattle-ref-unwind-safe](/quest/m0/rattle-ref-unwind-safe.md) - restores `RefUnwindSafe` across Rattle crates after `#831`
- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - shrinks the `specs/Allows.antt` allowlist
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - retires the last `kodecs-h264/src/encode/kernels.rs` entry from the `unsafe` allowlist
