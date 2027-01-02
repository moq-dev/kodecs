# [M] Move all Miri suites and rattle-package to nightly tier with scoped pre-release gating

## Goal

Enforce the 10-minute `main` merge ceiling (`kixel-ai/quest#3220`) and cut
~155 CPU-h/wk off `just ci` and the merge queue by moving **all 23 `miri-*`
suites** — both the 14 `miri-rattle-*` suites (0 failures in ~670 runs over
30d, ~68 CPU-h/wk, up to 11.1 GiB RAM) and all 9 FFI `miri-*` suites
(`miri-vaapi` 17–22m, `miri-vkvideo` 12.5m, `miri-nvenc` 3m, plus 6 others =
58 CPU-h/wk; 7/9 have 0 failures in 30d; uncacheable by `mbx`) — along with
`rattle-package` (28.8 CPU-h/wk, 3.8–8.9m wall, cold `-O3` rebuild with
`MBX_DISABLE=1`) from `tier = "gate"` to `tier = "nightly"` in `quest.toml`.
Keep fast fail-closed packaging checks in `just lint`, full daily coverage in
`Nightly / Full Linux gate`, and **crate-scoped, parallel pre-release gating**
in `.github/workflows/release.yml` so neither UB nor broken archives can ever
publish to crates.io.

Non-goals: moving `[tests.semver]` out of `tier = "gate"` or touching Nightly's
standalone strict `just semver` job (`semver` runs in ~17s p50 / 2.2 CPU-h/wk
and stays blocking); trimming `miri-vaapi` and `miri-vkvideo` internal test
runtimes (owned by
[cut-vaapi-vkvideo-miri-runtime](/quest/m1/cut-vaapi-vkvideo-miri-runtime.md));
retiring `release-plz` (owned by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md));
or modifying `AGENTS.md`.

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit implementing `kixel-ai/quest#3220`):

- ✅ **Move ALL 23 `miri-*` suites (14 `miri-rattle-*` + 9 FFI `miri-*`) and
  `rattle-package` from `tier = "gate"` to `tier = "nightly"`, flip FFI
  `miri-*` to `cache = true` with mechanically-checked transitive `inputs`, and
  remove `.#nightly` / `MIRI_SYSROOT` completely from the `main` merge hot
  path.** This supersedes the 2027-01-01 maintainer decision that kept FFI
  `miri-*` in `tier = "gate"` prior to the 10-minute merge ceiling
  (`kixel-ai/quest#3220`). Even after trimming `miri-vaapi`/`miri-vkvideo` to
  2–3m, keeping 9 FFI Miri tasks in `tier = "gate"` still boots `.#nightly`,
  builds/locks `MIRI_SYSROOT` for 3 targets, and runs 20–27 CPU-min + 18–25 GiB
  RAM on every `invalidate_all` commit (`Cargo.lock`, `snek.toml`,
  `just/rattle.py`). Handwritten FFI `unsafe` already relies on Nightly for
  live ASan/LSan (`just sanitize`) and real GPU runs (`NVIDIA`, `VA-API`), and
  pre-release gating prevents UB from ever publishing to crates.io (rejected:
  keeping FFI `miri-*` in `tier = "gate"`; dropping Miri coverage entirely).
- ✅ **Enforce pre-release gating in `.github/workflows/release.yml` via
  parallel, crate-scoped jobs (`verify-rattle-package`, `verify-miri`) driven
  by `detect`'s `release_crates` output rather than naive `just ci --tier
  nightly --base ...`.** Every `release-plz` commit modifies `Cargo.lock`
  (which is in `quest.toml`'s `invalidate_all`), so naive `quest test --tier
  nightly` on a release commit would miss 100% of task caches and trigger all
  23 Miri + all 14 `rattle-package` tasks even for a 1-crate release (45–60m).
  Scoping directly to `release_crates` (all publishable crates whose
  `Cargo.toml` version is ahead of their latest `<pkg>-v*` tag) runs in ~3–8m
  in parallel, needs no `quest` binary in `release.yml`, and fails closed on
  the exact tree being published (rejected: running `quest test --tier nightly`
  in `release.yml`; relying on prior Nightly runs without gating the release
  commit).

1. **Re-tier `quest.toml` tasks, fix FFI Miri caching/inputs, and drop stale
   `cpu_features`**:
   - Change `tier = "gate"` → `tier = "nightly"` for:
     - `[tests.rattle-package]` (also remove `cpu_features = true`: offline
       `.crate` verification checks archive completeness, not host ISA
       dispatch).
     - All 14 `[tests.miri-rattle-*]` tasks.
     - All 9 FFI `[tests.miri-*]` tasks (`miri-alsa`, `miri-mediacodec`,
       `miri-mediafoundation`, `miri-pipewire`, `miri-vaapi`, `miri-v4l`,
       `miri-nvenc`, `miri-videotoolbox`, `miri-vkvideo`).
   - Remove `cache = false` from the 6 FFI `miri-*` tasks that currently set it
     (`miri-mediacodec`, `miri-mediafoundation`, `miri-vaapi`, `miri-nvenc`,
     `miri-videotoolbox`, `miri-vkvideo`) and declare complete transitive
     workspace crate `inputs` (e.g. `kodecs-h264/`, `kodecs-h265/`,
     `rattle/rbsp/`) matching their `Cargo.toml` / `snek.toml` dependencies so
     Nightly cache keys are sound.
   - Remove `cpu_features = true` from `[tests.doctest]` so doctest passes
     share across hosts with different CPU feature sets.
   - Keep `[tests.semver]` in `tier = "gate"` and keep Nightly's standalone
     no-argument `semver` job untouched.
   - Note in root `snek.toml` comments that `snek` pin bumps (changing `mir2rs`
     codegen) should run `just ci --tier nightly` before landing.
2. **Teach `just ci` to honor `--tier` and update `Nightly / Full Linux gate`**:
   - In `just/gate.just` (or `just/ci.just` after split), default to
     `--tier gate` only when the caller passes no `--tier` / `--tier=*` flag,
     so `just ci --tier nightly ...` works without duplicate flags.
   - In `.github/workflows/nightly.yml`, update `Full Linux gate` to run
     `just ci --tier nightly --all --no-cache --no-phases` (which runs every
     `gate` + `nightly` task).
3. **Wire crate-scoped, parallel pre-release gating in
   `.github/workflows/release.yml` (coordinating with
   [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md))**:
   - Extend `detect` (`just/rattle.py` / `release.yml`) to emit the exact
     `release_crates` list (publishable, non-`release = false` crates whose
     `Cargo.toml` version is ahead of their latest `<pkg>-v*` tag, or fail
     closed to all publishable crates on parse/tag error).
   - On release commits (`is_release_commit != 'false'`), run parallel
     pre-release verification jobs gated before `Plz` (`publish`), with
     `setup-mbx` OIDC enabled:
     - `verify-rattle-package`: runs `just rattle-package` for the subset of
       `release_crates` that are Rattle crates or depend on Rattle crates
       (skipped with success if empty).
     - `verify-miri`: runs `just miri` in `.#nightly` for the subset of
       `release_crates` that have a Miri suite in `quest.toml` (skipped with
       success if empty).
   - Keep `Plz` directly `needs: [detect, mir, verify-rattle-package,
     verify-miri]` with explicit skip guards so any failure blocks crates.io
     publishing while non-release pushes pay 0s.
4. **Update `just/invariants.py` and add fast packaging-manifest lint**:
   - Update `miri_errors()` in `just/invariants.py` (and `just/invariants_test.py`)
     to require:
     - Every FFI `miri-*` and Rattle `miri-rattle-*` task has
       `tier == "nightly"`, keeping mechanical enforcement that every crate
       stays Miri-covered.
     - Every cached `miri-*` task declares every transitive local workspace
       crate dependency (from `Cargo.toml` + `rattle/rbsp/`) in its `paths` or
       `inputs` so cached Nightly passes can never be stale.
   - Verify every publishable Rattle crate's `Cargo.toml` `package.include`
     (when present) includes `/snek.toml`, `/mir/rpkg.sha256`, `/specs/**`,
     `/mir/sources.sha256`, and `/proofs/**` when present.
5. **Verification**:
   - Run `nix develop --command just lint` (verifying `just/invariants_test.py`
     and `just/invariants.py`).
   - Verify `quest test --tier gate --all --json` excludes all 23 `miri-*`
     tasks and `rattle-package`, while `quest test --tier nightly --all --json`
     includes them plus all `gate` tasks and `semver` remains in `tier = "gate"`.
   - Unit-test `release_crates` subset filtering (`verify-rattle-package` +
     `verify-miri` selection and fail-closed fallback) in `just/rattle_test.py`.
   - Run `nix develop --command just ci` and confirm `quest check` passes.

## Hosts

- linux - run `quest check`, `quest test --json`, `just lint`, `just miri`, and `just ci`.

## Related

- [cut-vaapi-vkvideo-miri-runtime](/quest/m1/cut-vaapi-vkvideo-miri-runtime.md) - trims `miri-vaapi` and `miri-vkvideo` from 12–19m to <3m so Nightly and pre-release `verify-miri` stay fast
- [fast-reference-gate-and-nightly-encode-sweeps](/quest/m1/fast-reference-gate-and-nightly-encode-sweeps.md) - adds `reference-h264-heavy` to `tier = "nightly"` and pre-release `kodecs-h264` gating
- [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md) - adds `is_release_commit` fast-pathing to `release.yml`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - cuts full-workspace invalidation frequency in `quest.toml`
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - also updates `just/invariants.py:miri_errors()`
