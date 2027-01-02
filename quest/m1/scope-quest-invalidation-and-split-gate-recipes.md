# [S] Narrow quest.toml invalidate_all, split just/gate.just, and declare task resource budgets

## Goal

Cut full-workspace gate invalidations from **33.9% of commits (112/330 in 7d)**
— eliminating wasted full-workspace rebuilds on `just/gate.just` (41
commits/7d), `quest.toml` (30), `justfile` (15), and `just/rattle.just` (5) —
by removing self-defeating recipe/config entries from `[repo] invalidate_all`,
splitting `just/gate.just` into per-domain modules attached to their owning
tasks, and declaring explicit `cpus` and `memory` reservations on heavy
`quest.toml` tasks to stop 62–70 GiB RAM spikes and host load-wait thrashing
(57.4h/wk).

Non-goals: dropping `just/rattle.py` from `invalidate_all` before
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)
retires `python just/rattle.py emit` from all 14 `build.rs` files (keeping
`just/rattle.py` in `invalidate_all` guarantees no Rattle-building task can
reuse a stale pass and `proofs_changed()` stays fail-closed); dropping
`Cargo.lock` or `Cargo.toml` from `invalidate_all` while non-workspace tasks
(`miri-*`, `reference`, `test-host`) depend on locked dependency versions;
moving tasks between Quest tiers (owned by
[async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md));
or changing `kodecs-vaapi` Miri tests or FFI Miri trigger inputs (owned by
[cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md)).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` CPU-first CI audit):

- ✅ **Split `just/gate.just` (41 touches/7d) into per-domain `just/*.just`
  files attached to their owning tasks, and drop `quest.toml` (30 touches/7d),
  `justfile` (15), `just/gate.just`, and `just/rattle.just` (5) from
  `invalidate_all` while keeping `Cargo.toml`, `Cargo.lock`, `just/rattle.py`,
  and `snek.toml` in `invalidate_all`** (rejected: keeping monolithic
  `just/gate.just` and `quest.toml` in `invalidate_all`, which defeats Quest's
  built-in per-`[tests.<name>]` diffing documented in `kixel-ai/quest`
  `docs/ci.md`; dropping `just/rattle.py` while 14 `build.rs` files still call
  `python just/rattle.py emit` or dropping `Cargo.lock` while non-workspace
  `miri-*` tasks rely on `invalidate_all` to catch dependency UB regressions).

1. **Split `just/gate.just` into per-domain modules**:
   - Break `just/gate.just` into focused files imported by root `justfile`:
     - `just/fetch.just` (`fetch`, `fetch-builds`, `fetch-tests`)
     - `just/lint.just` (`quest-check`, `lint`, `fix`)
     - `just/clippy.just` (`default-crates`, `test-cargo`, `clippy`, `clippy-reference`)
     - `just/test.just` (`test`, `test-sandboxed`, `parity`, `test-host`, `doctest`)
     - `just/reference.just` (`reference`)
     - `just/semver.just` (`semver`)
     - `just/miri.just` (`miri`, `miri-crates`)
     - `just/ci.just` (`check`, `ci`)
   - Update every `just/gate.just` path reference across `quest.toml`,
     `.github/workflows/nightly.yml` (benchmark change-detection list at
     `nightly.yml:360`), and docs/comments.
2. **Narrow `[repo] invalidate_all` in `quest.toml:27` and wire per-task `inputs`**:
   - Change `invalidate_all` from:
     `["Cargo.toml", "Cargo.lock", "justfile", "just/gate.just", "just/rattle.just", "just/rattle.py", "snek.toml", "quest.toml"]`
     to:
     `["Cargo.toml", "Cargo.lock", "just/rattle.py", "snek.toml"]`
     - `quest test` natively selects only the modified `[tests.<name>]` when a
       test table changes and selects all tasks when `[repo]` changes.
     - Attach each split `just/*.just` file to every task that invokes it
       (e.g., `just/lint.just` on `[tests.lint]`, `just/miri.just` on every
       `[tests.miri-*]`, `just/fetch.just` on tasks calling `fetch-*`,
       `just/clippy.just` on `clippy`/`test`/`doctest` since `test-cargo` lives
       there, `just/test.just` on `test`/`test-host`/`test-host-alsa`/`doctest`,
       `just/rattle.just` already on `[tests.rattle]` and
       `[tests.rattle-package]`).
     - Keep `.gitattributes` tracked consistently across every Rattle-consuming
       task (including `test-host-alsa` and all `[tests.miri-rattle-*]` tasks,
       or via `invalidate_all` if simpler) instead of only on `miri-alsa`/
       `miri-mediafoundation`/`miri-videotoolbox`.
     - Keep `just/rattle.py` in `invalidate_all` until
       [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)
       retires `build.rs`'s `just/rattle.py emit` call, and keep `Cargo.lock`
       and `Cargo.toml` in `invalidate_all` so dependency bumps always select
       and invalidate non-workspace `miri-*`, `reference`, and `test-host`
       tasks.
   - Update the stale top comment in `quest.toml:6-8` (Quest caches
     `workspace = "cargo"` per crate since `kixel-ai/quest#2466`).
3. **Declare explicit `cpus` and `memory` reservations in `quest.toml`**:
   - Add `cpus` and `memory` fields to heavy main-phase tasks (`test`,
     `clippy`, `doctest`, `reference`, `rattle-package`, `semver`, `miri-*`)
     grounded in 30d `v_host_gate_runs` observed peak RAM (`test`: 13 GiB,
     `clippy`: 9 GiB, `reference`: 8 GiB, `miri-rattle-h264`: 12 GiB,
     `miri-rattle-h265`/`mpegts`: 7 GiB, `doctest`/`semver`: 4 GiB,
     `rattle-package`: 4 GiB, FFI `miri-*`: 2–3 GiB) so `quest gate` prevents
     62–70 GiB host RAM spikes and overcommit thrashing.
4. **Verification**:
   - Run `quest check` and `nix develop --command just lint`.
   - Verify with `quest test --tier gate --json` and `--explain-key` against
     synthetic single-file diffs that:
     - Editing `just/lint.just` selects only `lint` (unaffected task digests
       stay identical).
     - Editing one `[tests.<name>]` in `quest.toml` selects only that task.
     - Editing `just/rattle.py` or `Cargo.lock` still selects every affected
       Rattle / Miri / Cargo task (fail-closed).
   - Run `nix develop --command just ci`.

## Hosts

- linux - run `quest check`, `quest test --explain-key`, `just lint`, and `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves heavy zero-catch tasks to `tier = "nightly"`
- [cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md) - fixes FFI Miri `inputs` over-triggering and adds `QUEST_WORKERS` cap in `just miri`
- [split-reference-gate-and-trim-redundant-builds](/quest/m1/split-reference-gate-and-trim-redundant-builds.md) - splits `reference` and trims redundant parity/clippy builds
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - retires `build.rs` `just/rattle.py emit`, enabling `just/rattle.py` removal from `invalidate_all` later
