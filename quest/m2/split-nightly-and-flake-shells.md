# [S] Split Nightly workflow and flake.nix devShells by domain

## Goal

Split the hosted jobs out of the monolithic 686-line `.github/workflows/nightly.yml` into domain-scoped scheduled workflows (keeping `public-async` jobs in `nightly.yml` so the runner allowlist stays valid without a dotfiles change, and updating `report.yml`, `alert.yml`, and `just lint` in lockstep) and move `flake.nix`'s 14 inline `devShells` definitions into `nix/shells/*.nix` so independent Nightly job changes and Nix shell edits stop colliding across concurrent PRs.

Non-goals: changing Nightly benchmark selection, action pins, or runner budgets (owned by `m0` Nightly quests), deduplicating `flake.lock` inputs or moving `release-plz`/`cargo-semver-checks` into `devShells.release` (owned by [Deduplicate flake.lock inputs and move release tools out of shared dev-shell](/quest/m2/dep-trim/nix-flake-and-shells.md)), or changing `justfile`/`inputs.txt` (owned by [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` audit):

- ✅ Split hosted jobs out of `.github/workflows/nightly.yml` into domain workflows in `m2` (after `m0` Nightly reliability/speedup work lands, while keeping `public-async` `reference` in `nightly.yml` because `dotfiles/nixos/modules/ci-public-workflows.nix` allowlists exact path `kodecs/.github/workflows/nightly.yml@refs/heads/main`) and factor `flake.nix`'s 14 inline `devShells` into `nix/shells/*.nix` (rejected: moving `reference` to a new file without a dotfiles runner-group allowlist PR, which would strand `public-async` jobs; splitting `nightly.yml` in `m1` while `m0` Nightly quests are open; keeping all 14 shells inline in `flake.nix`).

Implementation:

1. **Split hosted jobs out of `.github/workflows/nightly.yml` into domain workflows**:
   - Keep `.github/workflows/nightly.yml` (`name: Nightly`) for `reference` (and any other job targeting `[self-hosted, public-async]`, which `dotfiles/nixos/modules/ci-public-workflows.nix` admits by exact workflow path `kodecs/.github/workflows/nightly.yml@refs/heads/main`).
   - Move hosted jobs into cohesive scheduled workflows keeping `workflow_dispatch`:
     - `.github/workflows/nightly-ffi.yml` (`name: Nightly-FFI`): `v4l2`, `miri`, `sanitize` (including `pipewire-1_0`).
     - `.github/workflows/nightly-compat.yml` (`name: Nightly-Compat`): `semver`, `interop`, `windows`.
     - `.github/workflows/nightly-bench.yml` (`name: Nightly-Benchmarks`): `bench-plan`, `bench`, `bench-report`.
   - In `nightly-bench.yml`'s baseline lookup (`gh api repos/$GITHUB_REPOSITORY/actions/workflows/.../runs`), query `nightly-bench.yml` first and fall back to historical `nightly.yml` runs until `nightly-bench.yml` has its first passing scheduled run on `main`, so the first night after splitting does not lose its benchmark baseline.
   - Update both `.github/workflows/report.yml` and `.github/workflows/alert.yml` `workflow_run.workflows` lists to keep `Nightly` and add the new scheduled workflows (`Nightly-FFI`, `Nightly-Compat`, `Nightly-Benchmarks`) (`just lint` at `justfile:145-165` enforces exact 1-to-1 sync and currently matches single-token `[^ :]*` names like `nix-cache`; keep single-token names or relax `just lint`'s regex to match spaces). Keep `.github/report-run.test/test.sh` passing (its recorded API fixtures test `report-run.sh`'s generic issue lifecycle).
2. **Factor `flake.nix` `devShells` into `nix/shells/`**:
   - Extract the 14 inline `devShells` definitions (`default`, `ci`, `just`, `release`, `verus`, `fuzz`, `nightly`, `reference-build`, `reference`, `bench`, `vaapi`, `interop`, `pipewire-1_0`, `clips`) into modular files under `nix/shells/` (e.g., `nix/shells/common.nix`, `nix/shells/ci.nix`, `nix/shells/hw.nix`, `nix/shells/reference.nix`, `nix/shells/nightly.nix`), imported from `flake.nix`.
   - `quest.toml:25` (`shell = ["nix/"]`) already tracks `nix/` for task selection. `[tests.clippy-reference]` and `[tests.verify]` key their passes on the selected `dev_shell` derivation. Confirm no shell derivation changes unexpectedly (compatible whether [Deduplicate flake.lock inputs and move release tools out of shared dev-shell](/quest/m2/dep-trim/nix-flake-and-shells.md) lands before or after).
3. **Verification**:
   - Evaluate every `devShells.<name>` in `flake.nix` and confirm identical packages and `shellHook` behavior.
   - Run `nix develop --command just ci` (including `just lint` verifying `report.yml`/`alert.yml` sync and `.github/report-run.test/test.sh`), `actionlint`, and `zizmor --offline .github`.

## Hosts

- linux - evaluate Linux `devShells` and run `just lint` / `.github/report-run.test/test.sh`

## Related

- [Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget](/quest/m0/nightly-ci-reliability-and-budget.md) - `m0` Nightly fixes that edit `nightly.yml` first
- [Cut Nightly Rust benchmark runtime 4x via lazy Opus references and C-reference filtering](/quest/m0/nightly-bench-speedups.md) - `m0` Nightly benchmark changes in `nightly.yml`
- [Deduplicate flake.lock inputs and move release tools out of shared dev-shell](/quest/m2/dep-trim/nix-flake-and-shells.md) - also edits `flake.nix` `dev-shell` and `devShells.release`
- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - sibling conflict-magnet split
