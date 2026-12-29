# [M] Unblock the fast gate from rattle-package and speed up rattle.py

## Goal

Keep `just ci`'s `phase = "fast"` gate strictly limited to fast prerequisite
work (`just quest-check`, `just lint`, and `just rattle-check`), run
`just rattle-package` in parallel in `phase = "main"` with sound scoping and
optimized crate builds, and remove redundant full-tree copying and sequential
network/subprocess waits in `just/rattle.py`.

Non-goals: weakening crates.io offline package verification (every changed
publishable Rattle crate still verifies its unpacked `.crate` archive builds
and passes plain `cargo test --offline`, doctests included, with `snek`
blocked) or changing `snek` itself.

## Plan

Audit findings (2026-12-28):

- `quest.toml`'s `[tests.rattle]` sets `phase = "fast"`, `cache = false`,
  `paths = ["rattle/**", "kodecs-*/", "inputs/", ...]`, and runs
  `just rattle-check && just rattle-package`. Only `rattle-check` needs to run
  before Cargo tasks (to populate unpublished MIR into the host cache); bundling
  `rattle-package` into `phase = "fast"` serializes `clippy`, `test`,
  `doctest`, `verify`, and `miri-*` behind a cold, uncached package build on
  every change touching any `kodecs-*` crate.
- In `just/rattle.py`:
  - `verify()` sets `CARGO_TARGET_DIR = temp / "target"` and
    `RUSTC_WRAPPER = ""`, runs both `cargo check --offline` and
    `cargo test --offline` sequentially per crate, and loses the root
    workspace's `[profile.dev.package] *.opt-level = 3` settings (causing
    standalone unpacked tests for `kodecs-opus`, `kodecs-h264`, `kodecs-rtmp`,
    `kodecs-srt`, and `kodecs-mpegts` to run 5–10×+ slower unoptimized).
  - `workspace()` creates a fresh `git init` tempdir and byte-copies every
    `.rt`/`.antt`/`snek.toml`/`mir/` file across all 13 Rattle crates on every
    `build.rs` `emit` invocation.
  - `copy_worktree()` adds a detached git worktree and copies all tracked and
    untracked files in the repo into `/tmp`.
  - `action == "check"` runs `snek fetch <crate>` sequentially in a Python
    loop across all Rattle crates.

### Implementation steps

1. **Split `tests.rattle` in `quest.toml`**:
   - Keep `[tests.rattle]` (`phase = "fast"`, `cache = false`) running only
     `just rattle-check`.
   - Add `[tests.rattle-package]` in `phase = "main"` running
     `just rattle-package`. Because `quest.toml:21` forbids caching any task
     whose behavior depends on inputs outside its digest, either:
     - Configure `[tests.rattle-package]` with `workspace = "cargo"` (listing
       non-Rattle crates in `exclude_units` and passing `$QUEST_UNITS` to
       `just rattle-package $QUEST_UNITS`, so Quest's cache key encodes the
       exact tested crate set and never reuses a narrower `QUEST_BASE` pass for
       a wider base or `--all`), or
     - Keep `cache = false` on `[tests.rattle-package]` if it continues to
       select crates from `QUEST_BASE` directly.
2. **Speed up `verify()` and `copy_worktree()` in `just/rattle.py`**:
   - Drop the redundant `cargo check --offline` immediately preceding
     `cargo test --offline`, keeping `cargo fetch` and plain
     `cargo test --offline` intact so library tests, integration tests, and
     README doctests all continue to run from the unpacked `.crate` archive.
   - Forward the workspace's `[profile.dev.package]` `opt-level = 3` overrides
     (via `siblings.toml` / `--config`) for the unpacked crates and
     `klaw`/`rawzip`/`zlib-rs` so standalone unpacked tests run at full speed
     instead of unoptimized `-O0`.
   - Use reflinks (copy-on-write clones, falling back to `shutil.copy2` — never
     hardlinks, because `just rattle-prove` writes MIR records in `workspace()`
     and copies them back via `update_records()`, where hardlinks would raise
     `SameFileError` or mutate tracked checkout files in place) when staging
     files in `workspace()` and `copy_worktree()`.
3. **Scope `workspace()` for `emit` and parallelize `snek fetch`**:
   - For `action == "emit"`, stage only the target crate and its transitive
     Rattle `deps`/`program-deps` closure instead of all 13 Rattle crates.
   - Parallelize independent `snek fetch` checks in `action == "check"` using a
     bounded thread pool (`concurrent.futures.ThreadPoolExecutor`) while
     preserving deterministic error reporting.
4. **Verify**: confirm `quest test --tier gate --json` schedules
   `rattle-package` in `phase = "main"` alongside `clippy`/`test`/`doctest`,
   verify `just rattle-prove` still updates `mir/` cleanly without
   `SameFileError`, verify offline packaging still runs doctests and fails if
   `snek` is invoked or generated files are missing, and run `just ci`.

## Hosts

- linux - `just rattle-check`, `just rattle-package`, and `just ci` run on Linux

## Related

- [rattle-build-scripts.md](/quest/m1/ci-concurrency/rattle-build-scripts.md) - stops unnecessary `emit` re-triggers from `build.rs`
- [ci-workflows-cache-and-scoping.md](/quest/m1/ci-concurrency/ci-workflows-cache-and-scoping.md) - scopes `release.yml`'s `just rattle-package` runs
