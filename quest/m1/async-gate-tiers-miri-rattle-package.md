# [M] Move miri-rattle and rattle-package to nightly tier with pre-merge and pre-publish release gating

## Goal

Cut ~97 CPU-h/wk off `just ci` and the merge queue — advancing the 10-minute
`main` merge ceiling (`kixel-ai/quest#3220`) — by moving the two heaviest
zero-failure-to-date checks: all 14 `miri-rattle-*` suites (0 failures across
~670 runs over 30d, ~68 CPU-h/wk, up to 11.1 GiB RAM) and `rattle-package`
(28.8 CPU-h/wk, 3.8–8.9m wall, cold `-O3` rebuild with `MBX_DISABLE=1`) from
`tier = "gate"` to `tier = "nightly"` in `quest.toml`. Keep fast fail-closed
packaging checks in `just lint`, full daily coverage in `Nightly / Full Linux
gate`, and **pre-merge release-candidate gating in `just ci` plus pre-publish
backstops in `.github/workflows/release.yml`** so neither UB nor broken
archives can ever merge a release bump onto `main` (which would wedge
`release_always = false`) or publish to crates.io.

Non-goals: moving `[tests.semver]` out of `tier = "gate"` or touching Nightly's
standalone strict `just semver` job (`semver` runs in ~17s p50 / 2.2 CPU-h/wk
and stays blocking); removing the 9 path-scoped FFI `miri-*` suites from
`tier = "gate"` (they test handwritten `unsafe`, caught 5 failures in
`miri-vaapi`/`miri-nvenc` over 30d, and stay in `tier = "gate"` per the
2027-01-01 maintainer decision once
[cut-vaapi-vkvideo-miri-runtime](/quest/m1/cut-vaapi-vkvideo-miri-runtime.md)
trims `miri-vaapi` and `miri-vkvideo` under 3 minutes and removes transitive
codec triggers from `miri-vaapi`); redefining `Release / verify-rattle-package`
(owned by
[scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md));
or retiring `release-plz` (owned by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-run`) and refined 2027-01-02
(Orchestrator, `/quest-plan` 10-minute merge & compute ROI audit):

- ✅ **Move all 14 `miri-rattle-*` suites and `rattle-package` from
  `tier = "gate"` to `tier = "nightly"`, while keeping all 9 path-scoped FFI
  `miri-*` suites, `semver`, and the fast manifest lint in `tier = "gate"`.**
  Preserves the 2027-01-01 maintainer decision keeping handwritten-`unsafe` FFI
  Miri on `main` merges (where `miri-vaapi`/`miri-nvenc` caught 5 real failures
  in 30d), while [cut-vaapi-vkvideo-miri-runtime](/quest/m1/cut-vaapi-vkvideo-miri-runtime.md)
  brings `miri-vaapi` (<3m) and `miri-vkvideo` (<2m) well inside the 10-minute
  merge ceiling and drops transitive H.264/H.265 triggers from `miri-vaapi`
  (rejected: removing FFI `miri-*` from `tier = "gate"`, which would open a 24h
  UB window on handwritten `unsafe` and reverse the 2027-01-01 maintainer pick;
  keeping `miri-rattle-*` and `rattle-package` in `tier = "gate"`).
- ✅ **Run `release_crates`-scoped `nightly` checks (`rattle-package`,
  `miri-rattle-*`) PRE-MERGE on `release-plz-*` queue candidates inside
  `just ci` (zero overhead on non-release PRs) AND keep `release.yml`'s
  pre-publish `verify-rattle-package` + `verify-miri` backstop.** Because
  `.release-plz.toml` sets `release_always = false` and refuses to open a new
  release PR while any crate version is ahead of its latest tag, running
  `verify-miri` or `verify-rattle-package` *only* after the release PR merges
  would wedge all releases on a genuine failure until manual repair. Checking
  `release_crates` before the release PR merges rejects bad releases cleanly in
  the merge queue while avoiding `Cargo.lock` `invalidate_all` full-workspace
  rebuilds (rejected: post-merge-only `release.yml` gating; naive `just ci
  --tier nightly` on release commits, which hits `Cargo.lock` `invalidate_all`
  and runs all 23 Miri + 14 `rattle-package` tasks even for a 1-crate release).

1. **Re-tier `quest.toml` tasks and remove unnecessary `cpu_features`**:
   - Change `tier = "gate"` → `tier = "nightly"` for:
     - `[tests.rattle-package]` (also remove `cpu_features = true`: offline
       `.crate` verification checks archive completeness, not host ISA
       dispatch).
     - All 14 `[tests.miri-rattle-*]` tasks.
   - Keep all 9 FFI `[tests.miri-*]` tasks and `[tests.semver]` in
     `tier = "gate"`, and keep Nightly's standalone no-argument `semver` job
     untouched.
   - Remove `cpu_features = true` from `[tests.doctest]` so doctest passes
     share across hosts with different CPU feature sets.
   - Note in root `snek.toml` comments that `snek` pin bumps (changing `mir2rs`
     codegen) must run `just ci --tier nightly` before landing.
2. **Teach `just ci` to honor `--tier` and auto-gate release candidates
   pre-merge, and wire `Nightly / Full Linux gate`**:
   - In `just/gate.just` (or `just/ci.just` after split), default to
     `--tier gate` only when the caller passes no `--tier` / `--tier=*` flag,
     so `just ci --tier nightly ...` works cleanly without duplicate flags.
   - Extend `just/rattle.py` `detect-release` (building on
     [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md)'s
     `is_release_commit` contract without changing its `verify-rattle-package`
     step) to also emit `release_crates`: the publishable, non-`release = false`
     crates whose `Cargo.toml` version is ahead of their latest `<pkg>-v*` tag
     (failing closed on parse/tag error).
   - On Linux when `just ci` runs in `tier = "gate"` (including `queue-build.yml`
     candidates) and `release_crates` is non-empty (e.g. a `release-plz-*` PR
     bumping crate versions): after the normal `gate` pass, run
     `just rattle-package` for the Rattle-backed subset of `release_crates` and
     `just miri` for the `miri-rattle-*` subset of `release_crates` (FFI crates
     already ran in `tier = "gate"`). Non-release PRs have empty
     `release_crates` and pay <0.1s (`tomllib` + `git tag`).
   - In `.github/workflows/nightly.yml`, update `Full Linux gate` to run
     `just ci --tier nightly --all --no-cache --no-phases` (which includes
     every `gate` + `nightly` task).
3. **Add `verify-miri` backstop to `.github/workflows/release.yml`**:
   - Build directly on
     [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md)'s
     `detect` (`is_release_commit != 'false'`) and `verify-rattle-package`
     (`QUEST_RELEASE_VERIFY=1`) without modifying its `verify-rattle-package`
     condition or scope: add a parallel `verify-miri` job (gated on
     `is_release_commit != 'false'` and non-empty `release_rattle_miri_crates`,
     using `.#nightly` + `setup-mbx` OIDC) that runs `just miri` for the Rattle
     crates being published, and include `verify-miri` in `Plz`'s `needs:` with
     a fail-closed skip guard.
4. **Update `just/invariants.py`, `AGENTS.md`, and `README.md`**:
   - In `just/invariants.py` (and `just/invariants_test.py`):
     - Update `miri_errors()` so FFI `miri-*` tasks require `tier == "gate"`
       while Rattle `miri-rattle-*` tasks require `tier == "nightly"`, keeping
       mechanical enforcement that every crate stays Miri-covered.
     - Verify every publishable Rattle crate's `Cargo.toml` `package.include`
       (when present) includes `/snek.toml`, `/mir/rpkg.sha256`, `/specs/**`,
       `/mir/sources.sha256`, and `/proofs/**` when present.
   - Update `AGENTS.md:5` to note that the Linux merge-queue gate covers
     reference, semver, and FFI Miri while `just ci --tier nightly` adds
     `miri-rattle-*` and `rattle-package`, and update `README.md:181` so the
     "as Nightly does" command reads
     `nix develop --command just ci --tier nightly --all --no-cache --no-phases`.
5. **Verification**:
   - Run `nix develop --command just lint` (verifying `just/invariants_test.py`
     and `just/invariants.py`).
   - Verify `quest test --tier gate --all --json` excludes `miri-rattle-*` and
     `rattle-package` while keeping FFI `miri-*` and `semver`, and
     `quest test --tier nightly --all --json` includes all `gate` + `nightly`
     tasks.
   - Unit-test `release_crates` detection and pre-merge/pre-publish subset
     selection (including fail-closed fallback and non-release empty-set fast
     path) in `just/rattle_test.py`.
   - Run `nix develop --command just ci` and confirm `quest check` passes.

## Hosts

- linux - run `quest check`, `quest test --json`, `just lint`, `just miri`, and `just ci`.

## Related

- [cut-vaapi-vkvideo-miri-runtime](/quest/m1/cut-vaapi-vkvideo-miri-runtime.md) - trims FFI `miri-vaapi` and `miri-vkvideo` from 12–19m to <3m and removes transitive codec triggers from `miri-vaapi`
- [fast-reference-gate-and-nightly-encode-sweeps](/quest/m1/fast-reference-gate-and-nightly-encode-sweeps.md) - adds `reference-h264-heavy` to `tier = "nightly"` and the same pre-merge/pre-publish `release_crates` hook for `kodecs-h264`
- [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md) - owns `Release / verify-rattle-package` and `detect-release` fast-pathing in `release.yml`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - cuts full-workspace invalidation frequency in `quest.toml`
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - also updates `just/invariants.py:miri_errors()`
