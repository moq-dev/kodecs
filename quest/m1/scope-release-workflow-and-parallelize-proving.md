# [S] Fast-path Release workflow, move verify-rattle-package to releases, and parallelize proving

## Goal

Cut GitHub Actions `Release` compute burn by ~80% (from 50.8 runner-h/wk —
~200 vCPU-hours/wk across 3 cold Nix VMs per `main` push, peaking at 14.4
runner-h/day — down to ~8–10 runner-h/wk) by skipping no-op MIR/Nix/package/Plz
work on non-Rattle and non-release `main` pushes, moving
`verify-rattle-package` (23.7 runner-h/wk, 169 runs, 0 failures) to run only on
release commits (backed by Nightly), and parallelizing `snek prove` in
`just/rattle.py`.

Non-goals: replacing `release-plz` with `snek release` (owned by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md));
removing `just/rattle.py` staging before `snek-v0.4.0` (owned by
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md));
or changing any GitHub Actions `environment`, OIDC, or token privilege boundary
(`environment: mir-write` and `environment: publish` stay strictly unchanged).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` CPU-first CI audit):

- ✅ **Fast-path `detect` in pure bash/git/curl (zero Nix) with a dedicated
  `Publish proven MIR` baseline lookup separate from `verify-rattle-package`**
  (rejected: booting 3 cold `ubuntu-latest` Nix VMs on every push to `main`,
  ~35–47×/day; reusing `.github/release-base.sh`'s `verify-rattle-package`
  lookup as the MIR baseline, which would fall out of the 100-run window once
  archive verification is release-only and force full proofs on every push).
- ✅ **Run `verify-rattle-package` in `release.yml` only on untagged release
  commits (plus daily in `Nightly / Full Linux gate`), and skip stale
  `release-pr` runs with an early tip check before Nix instead of
  `cancel-in-progress`** (rejected: cold-building `.crate` tarballs at `-O3`
  with `MBX_DISABLE=1` 169×/wk on non-release pushes; `cancel-in-progress:
  true`, which makes `.github/report-run.sh` file false `Release is failing on
  main` alerts on every cancelled run; changing `environment: publish` or token
  scopes).

1. **Separate MIR baseline lookup from archive baseline and extend `detect`
   (`.github/release-base.sh`, `.github/workflows/release.yml:13-43`)**:
   - Keep `detect` lightweight on `ubuntu-latest` without `install-nix-action`.
   - Split baseline discovery cleanly (e.g. `.github/release-base.sh --job
     "Publish proven MIR"` vs `--job "verify-rattle-package"`):
     - `mir_base`: the most recent ancestor push on `main` where `Publish
       proven MIR` concluded `success` (or `Detect Rattle` succeeded and
       confirmed public MIR). Pass `mir_base` as `QUEST_BASE` to the `mir` job
       so `release_changes()` in `just/rattle.py` always has a recent MIR
       baseline independent of release cadence.
     - `pkg_base`: kept separate for archive verification (on release commits,
       verify the release's changed/published crates against the last verified
       archive baseline or full set if none is in the window).
   - Compute two outputs in `detect` (pure bash/git/Python `tomllib`/curl):
     - `mir_needed`: `"true"` if (a) `mir_base` is empty, (b) any Rattle proof
       input (`.rt`, `.antt`, `snek.toml`, `*/mir/**`, `flake.nix`,
       `flake.lock`, `nix/**`, `rust-toolchain.toml`, `just/rattle.*`,
       `.github/workflows/release.yml`) changed in `mir_base..HEAD`, OR (c) a
       parallel `curl -sfI` HEAD probe of every Rattle crate's `mir/rpkg.sha256`
       against `mir-url` in root `snek.toml` finds any missing object or
       network error (fail closed).
     - `is_release_commit`: `"true"` if any publishable, non-`release = false`
       crate's `Cargo.toml` version is ahead of its latest `<package>-v*` git
       tag (matching `just/nightly.just:122-151`, read directly via `tomllib`
       in <0.1s).
2. **Eliminate redundant work in `Publish proven MIR` (`.github/workflows/release.yml:45-110`)**:
   - Gate the `mir` job on `needs.detect.outputs.mir_needed == 'true'` so
     non-Rattle pushes skip Nix installation and `.#release` download entirely
     (preserving `mir-ready.yml` and Nightly's daily full backstop).
   - Pass `QUEST_BASE: ${{ needs.detect.outputs.mir_base }}` to `just mir scope`.
   - Guard `Verify public MIR from a fresh cache` (`release.yml:108-109`) with
     `if: steps.plan.outputs.mir_crates != ''` so a `mir` run that proves zero
     crates does not re-download and verify all 14 crates from scratch.
   - In `just/rattle.py:587-588`, parallelize `snek prove` across `crates` with
     `ThreadPoolExecutor(max_workers=...)` honoring `QUEST_WORKERS` (preserving
     deterministic error reporting and `update_records` on `prove`).
3. **Gate `verify-rattle-package` on release commits only (`.github/workflows/release.yml:112-127`)**:
   - Run `verify-rattle-package` only when
     `needs.detect.outputs.is_release_commit == 'true'` (after `mir` succeeds
     or is skipped as unneeded), testing every crate about to be published
     offline without `snek` on `PATH` before `publish` runs.
   - Decouple `verify-rattle-package` from `mir`'s `package_scope` output
     (`just mir scope` derives `package_scope` from `mir_base`, which can be
     newer than the last verified archive if an earlier release commit failed
     packaging). Instead, always run `just rattle-package` on release commits
     scoped by `pkg_base` (or the full publishable Rattle set when `pkg_base`
     is empty) and never skip based on `needs.mir.outputs.package_scope`.
   - Note: this supersedes the 2026-12-30 `#917` (`rattle-ci-scoping-and-caching.md`)
     preference for per-push `verify-rattle-package` on `main` while preserving
     its core invariant — fail-closed offline `.crate` verification before any
     crates.io publish — plus daily coverage in `Nightly / Full Linux gate`.
4. **Skip Nix and 13-crate materialization on stale/non-release `Plz` runs (`.github/workflows/release.yml:129-160`, `just/nightly.just:108-152`)**:
   - Keep `Plz` inside the exact same `environment: publish`, `id-token: write`,
     `moq-bot` token, and `concurrency: { group: release, queue: max }`
     boundary (never `cancel-in-progress: true`, so `.github/report-run.sh`
     never fires false `Release is failing on main` alerts).
   - Add a pure-git early-exit step **before** `cachix/install-nix-action`:
     when `needs.detect.outputs.is_release_commit != 'true'` AND
     `git ls-remote origin refs/heads/main` is already ahead of `$GITHUB_SHA`,
     exit `0` immediately (~3s, zero Nix install, zero materialization,
     `conclusion == success`).
   - Inside `just release`, run `just/rattle.py release release-plz release`
     **only** when `is_release_commit == 'true'` (skipping 13-crate
     materialization on normal non-release pushes that only need
     `release-plz release-pr`; verify whether `release-plz release-pr` needs
     `snek fetch` for `cargo-semver-checks` on Rattle crates and fetch MIR
     without materializing `src/generated/` if so).
   - Preserve all 4 publish-ordering guards from `just/nightly.just:108-152`.
5. **Verification**:
   - Unit-test `mir_base` vs `pkg_base` selection, `mir_needed`,
     `is_release_commit`, early tip-exit logic, and parallel `snek prove` error
     propagation in `just/rattle_test.py`.
   - Run `nix develop --command just lint` (verifying `.github/report-run.test/test.sh`
     and `just/rattle_test.py`) and `nix develop --command just ci`.

## Hosts

- linux - run `just/rattle_test.py`, `just lint`, and `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves `rattle-package` to `tier = "nightly"` in `quest.toml`
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - retires `just/rattle.py` temp-git staging once `snek-v0.4.0` ships
- [replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md) - Stage 2 `release-plz` replacement (preserves these fast-path/pre-release bounds)
