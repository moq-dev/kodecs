# [S] Cache fuzz builds and safely scope release.yml and bench-size.sh

## Goal

Eliminate cold uncached fuzz builds and redundant full-workspace Rattle work in
GitHub Actions workflows: wire `mbx` caching (including the `.#fuzz`
`shellHook`) into `fuzz.yml`, avoid re-proving and cold-packaging unchanged
Rattle crates on non-Rattle pushes to `main` without blocking release PR
refreshes or weakening publishing isolation, and keep Nightly's
`bench-size.sh --check` from building throwaway cold release binaries.

Non-goals: restoring cached artifacts from the shared `mbx` bucket inside the
privileged crates.io publishing job (`release` in `release.yml`, which holds
the GitHub App write token and crates.io OIDC grant and must always build
without a shared cache), weakening release publication integrity, or changing
the set of nightly fuzz targets.

## Plan

Audit findings (2026-12-28):

- `.github/workflows/fuzz.yml` + `flake.nix`:
  - `fuzz.yml` discovers and spawns 58 separate fuzz jobs every night, none of
    which call `kixel-ai/quest/.github/actions/setup-mbx`.
  - `devShells.fuzz` in `flake.nix` has no `shellHook` to put `mbx`'s Cargo
    shim ahead of its pinned nightly Cargo on `PATH`, so adding `setup-mbx`
    alone would still compile cold.
- `.github/workflows/release.yml`:
  - `detect` outputs `has_rattle=true` on every commit (including doc/quest
    commits) because Rattle crates exist in the repo, and `checkout` uses the
    default shallow depth (`fetch-depth: 1`).
  - `mir` runs `just mir` (`snek prove --check`) on all 13 Rattle crates on
    every push to `main`.
  - `verify-rattle-package` runs `just rattle-package` with no `QUEST_BASE`,
    cold-compiling and testing all 12+ publishable Rattle crates sequentially
    on every push to `main`. (`verify()` in `just/rattle.py:274` intentionally
    sets `RUSTC_WRAPPER=""` with fresh target/cache dirs for clean offline
    archive testing, so `setup-mbx` is intentionally omitted from
    `verify-rattle-package` and `release`.)
  - `verify-rattle-package` gates on `needs.mir.result == 'success'`, and
    `release` gates on `needs.verify-rattle-package.result == 'success'`, so
    skipping `mir` or `verify-rattle-package` at the job level without updating
    those conditions would also skip `release` and strand release PR refreshes
    when a docs push closely follows a feature push.
  - `changed_crates()` in `just/rattle.py:67-72` selects only crates whose own
    package changed (and `package-copy` adds dependencies, not dependents).
- `scripts/bench-size.sh` (called with `--check` in `nightly.yml`'s `gate`
  job):
  - Creates a throwaway `.tmp/bench-size.XXXXXX/target` and builds an empty
    `--release` binary (`cargo build --release`) even in `--check` mode, before
    checking 5 codec probes sequentially without sharing a target directory.

### Implementation steps

1. **Wire `mbx` into `flake.nix`'s `devShells.fuzz` and `fuzz.yml`** (exclude
   `release.yml`'s `release` and `verify-rattle-package` jobs — publishing
   always builds without the shared cache, and `verify-rattle-package`
   intentionally disables `RUSTC_WRAPPER` for isolated archive verification):
   - Add the `mbx` Cargo-shim `shellHook` (matching `devShells.nightly` in
     `flake.nix`) to `devShells.fuzz`.
   - Add `id-token: write` permission and
     `kixel-ai/quest/.github/actions/setup-mbx` (`auth: oidc`) to hosted
     `fuzz.yml` jobs (`runner.environment != 'self-hosted'`), plus local `mbx`
     setup matching `nightly.yml` for the self-hosted `kernels` job, and add a
     pre-fuzz step inside `nix develop .#fuzz` asserting `command -v cargo`
     resolves to `mbx`'s shim so silent cache bypasses fail loud.
2. **Scope `release.yml` Rattle checks fail-closed without blocking `release`**:
   - Use `fetch-depth: 0` (with `filter: blob:none`) in `release.yml`'s
     checkouts so git history is available for diffing.
   - Determine the last `main` commit whose `verify-rattle-package` job
     actually succeeded (via GitHub Actions API, matching `nightly.yml`'s
     `bench-plan` pattern — never just the immediately preceding `main` commit,
     which could have uploaded MIR and then failed `verify-rattle-package`).
     Fail closed to a full run if no passing baseline is found or if any Rattle
     crate's `mir/rpkg.sha256` is not yet live on `mir.moq.dev`.
   - When every MIR digest is already published and `git diff` from that last
     passing commit touches no Rattle crate, `snek.toml`, `Cargo.toml`,
     `Cargo.lock`, or `just/rattle.*`, skip the heavy proof/package work
     *inside* the `mir` and `verify-rattle-package` job steps (exiting 0) and
     leave both jobs' `if:` conditions unchanged — never allow `skipped` in
     `release`'s `if:` condition, because a failed `mir` job also causes
     `verify-rattle-package` to be skipped and must continue blocking
     `release`. Skipping inside the steps keeps `release` (`Plz`) running on
     unrelated pushes while preserving fail-closed gating on proof failures.
   - When only a subset of Rattle crates changed since that passing baseline,
     pass `QUEST_BASE` to `just rattle-package` and update `just/rattle.py`'s
     `changed_crates()` to include publishable workspace dependents of changed
     Rattle crates (so dependent crates' archives are also tested).
3. **Avoid throwaway cold release builds in `scripts/bench-size.sh --check`**:
   - Skip the empty `--release` `cargo build` and `stat` when running in
     `--check` mode (which only verifies the Rust size probes compile), and
     reuse a stable target directory (such as
     `${CARGO_TARGET_DIR:-target}/bench-size`) so `mbx` and Cargo reuse
     compiled dependencies across runs.
4. **Verify**: check that `nix develop .#fuzz --command sh -c 'command -v cargo'`
   resolves to `mbx`'s shim, run `just lint` (which validates workflow/watcher
   invariants), run `scripts/bench-size.sh /tmp/check.json --check`, and run
   `just ci`.

## Hosts

- linux - workflow lint checks, `.#fuzz`, and `bench-size.sh --check` run on Linux

## Related

- [Stop Cloudflare edge-caching 404s on mir.moq.dev](/quest/m0/mir-404-no-cache.md) - stops `release.yml` `just mir verify` from failing on edge-cached 404s
- [rattle-gate-and-packaging.md](/quest/m1/ci-concurrency/rattle-gate-and-packaging.md) - speeds up `just rattle-package` itself
