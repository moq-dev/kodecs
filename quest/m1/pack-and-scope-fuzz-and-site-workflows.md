# [S] Pack and scope Fuzz jobs by crate and eliminate non-release Site churn

## Goal

Cut GitHub Actions `Fuzz` compute by **~80%** — from **103 cold VM jobs/night
(11.1 runner-h/night = ~78 runner-h/wk across 85 targets in 23 crates, with
only 9 targets ever crashing in 30d)** down to **~15 runner-h/wk** — and cut
`Site` workflow churn by **>90%** — from **60 deploys/wk (4.8 runner-h/wk, 0
failures)** down to **~3–5 runs/wk** — while preserving full fuzz coverage on
active crates, twice-weekly full sweeps to prevent corpus cache eviction, and
intact `main` failure alerting.

Non-goals: deleting fuzz targets or shrinking per-target fuzz time on actively
changing crates; changing `alert.yml` / `report.yml` monitoring contracts; or
moving `Site` deployment off `main` onto tag pushes (which would bypass
`alert.yml`'s `branches: [main]` filter).

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit implementing `kixel-ai/quest#3220`):

- ✅ **Pack `Fuzz` jobs by crate (grouping the 7 single-target FFI crates into
  1 shared `ffi` job and isolating `kodecs-h264-reference` in its own job),
  run 2–4 targets concurrently inside multi-target crate jobs, and scope
  Tue/Wed/Fri/Sat/Sun runs to crates touched (directly or transitively) in the
  last 7 days while running full sweeps twice weekly (Mon 300s + `--minimize`,
  Thu 60s refresh)** (rejected: 103 separate VM/Nix/Cargo jobs every night;
  running `-runs=0` on unchanged crates Tue–Sun, which is a pure no-op on an
  unchanged binary; Monday-only full sweeps, which risk hitting GitHub's 7-day
  `actions/cache` eviction TTL if a run is delayed).
- ✅ **Narrow `.github/workflows/site.yml`'s `push.paths` from
  `kodecs-*/Cargo.toml` to only the 5 crates linked by `site/wasm` and
  `demo/wasm`, plus a 2-second pre-Nix `^version = ` diff gate on `push`**
  (rejected: triggering `Site` on `push: tags:`, which breaks `alert.yml`'s
  `branches: [main]` failure watcher; keeping 60 Nix + Chromium deploys/wk on
  unrelated dependency edits).

1. **Pack and scope `Fuzz` (`.github/fuzz-targets.sh`, `.github/workflows/fuzz.yml`,
   `just/fuzz.just`)**:
   - Update `.github/fuzz-targets.sh` to emit a crate-grouped matrix (`{crate,
     arch, targets, budget_secs}`):
     - Keep all uniqueness checks and x86-64 target validation intact so
       `just lint` (`bash .github/fuzz-targets.sh > /dev/null` and the
       `fromJSON(needs.discover.outputs.matrix)` check) keeps failing closed on
       duplicate or renamed targets.
     - Emit 1 job per crate for multi-target crates and `kodecs-h264-reference`
       (isolated so `.#reference` stays out of pure-Rust jobs), and pack the 7
       single-target FFI crates (`kodecs-alsa`, `kodecs-mediacodec`,
       `kodecs-mediafoundation`, `kodecs-pipewire`, `kodecs-v4l`,
       `kodecs-videotoolbox`, `kodecs-vkvideo`) into 1 shared `ffi` job.
     - Compute active crates in `discover` via `cargo metadata` reverse
       dependencies + `rattle_dependents()` (`rattle/rbsp/`) over commits in
       the last 7 days (treating `Cargo.lock`, `flake.lock`, `snek.toml`,
       `just/fuzz.just`, and `.github/workflows/fuzz.yml` as dirtying affected
       or all crates; fail closed to all crates on any git/metadata error).
   - Schedule cadence in `.github/workflows/fuzz.yml`:
     - **Monday** (`0 8 * * 1`): all crates, `-max_total_time=300` +
       `--minimize`.
     - **Thursday** (`0 8 * * 4`): all crates, `-max_total_time=60` (refreshes
       every crate's corpus cache well inside GitHub's 7-day TTL).
     - **Tue/Wed/Fri/Sat/Sun** (`0 8 * * 0,2,3,5,6`): active crates only,
       `-max_total_time=300` (if zero crates are active, emit an empty matrix
       and skip cleanly without error).
     - `workflow_dispatch`: runs all crates (with optional `crate` / `target`
       input filter for targeted debugging).
   - Hardening inside each crate fuzz job:
     - Key corpus caches by **crate + arch** (`fuzz-corpus-v2-${{ runner.os }}-${{
       runner.arch }}-${{ matrix.crate }}-...`) covering all targets in that
       crate, so adding/removing a target never invalidates sibling crates.
     - Run 2–4 targets concurrently within multi-target crate jobs (`kodecs-webrtc`
       10, `kodecs-mpegts` 9, `kodecs-rtsp` 9, etc.) bounded by runner cores
       and ASan memory so every job finishes well under the 60m timeout.
     - Never abort a job on the first target crash: run all targets in the
       shard, record per-target exit status, save corpora with
       `if: ${{ !cancelled() }}`, upload `*/fuzz/artifacts/` under unique
       `fuzz-${{ runner.arch }}-${{ matrix.crate }}` artifact names on failure,
       and exit non-zero at the end if any target failed.
     - Keep `RUSTFLAGS="--cfg mir2rs_test_sets"` strictly scoped inside
       `just/fuzz.just`'s per-target invocation so `kernels`/`h265_kernels`
       never leak flags to sibling targets.
   - Verify `.github/workflows/report.yml` and `.github/workflows/alert.yml`
     still watch `Fuzz` cleanly after updating its cron triggers.
2. **Eliminate non-release `Site` churn (`.github/workflows/site.yml`)**:
   - Replace `kodecs-*/Cargo.toml` in `on.push.paths` with only the 5 crates
     actually linked by `site/wasm/Cargo.toml` and `demo/wasm/Cargo.toml`:
     - `kodecs-h264/Cargo.toml`
     - `kodecs-h265/Cargo.toml`
     - `kodecs-mp4/Cargo.toml`
     - `kodecs-opus/Cargo.toml`
     - `kodecs-yuv/Cargo.toml`
   - Add a 2-second pure-git check step **before** `cachix/install-nix-action`:
     on `push` (never on `workflow_dispatch`, and failing closed to `run=true`
     if `github.event.before` is missing, zero, or not an ancestor), inspect
     `git diff --name-only "$BEFORE..HEAD"`; if every changed file is in those
     5 `Cargo.toml` manifests AND `git diff -U0 "$BEFORE..HEAD" -- ...` has no
     `^[+-]version = ` line, set `run=false` and skip Nix, `just site-test`,
     and `just deploy-site` (exiting `0` on `main` so `Report`/`Alert` stay
     green).
3. **Verification**:
   - Unit-test `.github/fuzz-targets.sh` (active-crate transitive discovery,
     Monday/Thursday/weekday schedules, duplicate/missing x64 target rejection,
     and single-target FFI packing) and the `site.yml` version-only skip logic.
   - Verify `nix develop --command just lint` passes (including
     `fuzz-targets.sh`, `report.yml`/`alert.yml` schedule watcher checks, and
     `.github/report-run.test/test.sh`).
   - Run a local smoke test of a multi-target crate shard (e.g. `kodecs-flv`
     with `-max_total_time=5`) verifying per-target failure isolation and
     exit-code aggregation.
   - Run `nix develop --command just ci` and `quest check`.

## Hosts

- linux - run `.github/fuzz-targets.sh`, local `just fuzz` shard smoke test, `just lint`, and `just ci`.

## Related

- [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md) - cuts `Release` GitHub Actions compute by ~80%
- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - cuts `Queue` GitHub Actions compute and moves heavy checks async
