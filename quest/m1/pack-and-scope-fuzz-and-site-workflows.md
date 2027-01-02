# [S] Pack Fuzz jobs by crate with nightly/weekly budgets and eliminate non-release Site churn

## Goal

Cut GitHub Actions `Fuzz` compute by **~75–80%** — from **103 cold VM
jobs/night (11.1 runner-h/night = ~78 runner-h/wk across 85 targets in 23
crates, with only 9 targets ever crashing in 30d)** down to **~16–18
runner-h/wk** — and cut `Site` workflow churn by **>90%** — from **60
deploys/wk (4.8 runner-h/wk, 0 failures)** down to **~3–5 runs/wk** — while
continuing to fuzz every single target every night (eliminating 7-day
`actions/cache` eviction risk) and keeping `main` failure alerting intact.

Non-goals: deleting fuzz targets or skipping unchanged crates (with 45 commits
to `Cargo.lock`, 16 to `snek.toml`/`flake.lock`/fuzz configs, and all 23 crates
touched in a typical 7-day window, 7-day active-crate scoping would select
every crate anyway); changing `alert.yml` / `report.yml` monitoring contracts;
or moving `Site` deployment off `main` onto tag pushes (which would bypass
`alert.yml`'s `branches: [main]` filter).

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit implementing `kixel-ai/quest#3220`):

- ✅ **Pack `Fuzz` jobs by crate (grouping the 7 single-target FFI crates into
  1 shared `ffi` job and isolating `kodecs-h264-reference` in its own job),
  run up to `min(nproc, 4)` targets concurrently inside each crate job, and use
  a deterministic Mon (`-max_total_time=300` + `--minimize`) vs Tue–Sun
  (`-max_total_time=120`) schedule** — cutting 103 cold VM boots/Nix
  installs/Cargo compiles to ~20–24 jobs and slashing runner-hours from ~78h/wk
  to ~16–18h/wk while still fuzzing every target every night so no corpus ever
  risks GitHub's 7-day `actions/cache` eviction TTL (rejected: 103 separate
  VM/Nix/Cargo jobs every night; 7-day git/reverse-dep active-crate scoping,
  which matches ~100% of crates at this repo's commit rate and adds complex
  logic for zero savings; Monday-only sweeps, which risk 7-day cache eviction
  on delayed runs).
- ✅ **Narrow `.github/workflows/site.yml`'s `push.paths` from
  `kodecs-*/Cargo.toml` to only the 5 crates linked by `site/wasm` and
  `demo/wasm`, plus a 2-second pre-Nix `^version = ` diff gate on `push`**
  (rejected: triggering `Site` on `push: tags:`, which breaks `alert.yml`'s
  `branches: [main]` failure watcher; keeping 60 Nix + Chromium deploys/wk on
  unrelated dependency edits).

1. **Pack `Fuzz` by crate with intra-job concurrency and deterministic budgets
   (`.github/fuzz-targets.sh`, `.github/workflows/fuzz.yml`, `just/fuzz.just`)**:
   - Update `.github/fuzz-targets.sh` to emit a crate-grouped matrix (`{crate,
     arch, targets}`):
     - Keep all uniqueness checks and x86-64 target validation intact so
       `just lint` (`bash .github/fuzz-targets.sh > /dev/null` and the
       `fromJSON(needs.discover.outputs.matrix)` check) keeps failing closed on
       duplicate or renamed targets.
     - Emit 1 job per crate for multi-target crates and `kodecs-h264-reference`
       (isolated so `.#reference` stays out of pure-Rust jobs), and pack the 7
       single-target FFI crates (`kodecs-alsa`, `kodecs-mediacodec`,
       `kodecs-mediafoundation`, `kodecs-pipewire`, `kodecs-v4l`,
       `kodecs-videotoolbox`, `kodecs-vkvideo`) into 1 shared `ffi` job.
   - Schedule cadence in `.github/workflows/fuzz.yml`:
     - **Monday** (`0 8 * * 1`): all crate jobs, `-max_total_time=300` +
       `--minimize` (~4.5 runner-h).
     - **Tue–Sun** (`0 8 * * 0,2-6`): all crate jobs, `-max_total_time=120`
       (~2.0 runner-h/night × 6 = ~12 runner-h).
     - `workflow_dispatch`: runs all crate jobs (with optional `crate` /
       `target` input filter for targeted debugging).
   - Hardening inside each crate fuzz job:
     - Key corpus caches by **crate + arch** (`fuzz-corpus-v2-${{ runner.os }}-${{
       runner.arch }}-${{ matrix.crate }}-...`) covering all targets in that
       crate, so adding/removing a target never invalidates sibling crates.
     - Run up to `min(nproc, 4)` targets concurrently within multi-target crate
       jobs (`kodecs-webrtc` 10, `kodecs-mpegts` 9, `kodecs-rtsp` 9, etc.),
       bounded by runner cores and ASan memory so every job finishes well under
       the 60m timeout (~10–15m worst case on Monday, ~5–8m Tue–Sun).
     - Never abort a job on the first target crash: run all targets in the
       shard, record per-target exit status, save corpora with
       `if: ${{ !cancelled() }}`, upload `*/fuzz/artifacts/` under unique
       `fuzz-${{ runner.arch }}-${{ matrix.crate }}` artifact names on failure,
       and exit non-zero at the end if any target failed.
     - Keep `RUSTFLAGS="--cfg mir2rs_test_sets"` strictly scoped inside
       `just/fuzz.just`'s per-target invocation so `kernels`/`h265_kernels`
       never leak flags to sibling targets.
   - Verify `.github/workflows/report.yml` and `.github/workflows/alert.yml`
     still watch `Fuzz` cleanly.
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
   - Unit-test `.github/fuzz-targets.sh` (crate grouping, single-target FFI
     packing, isolated `kodecs-h264-reference`, duplicate/missing x64 target
     rejection) and the `site.yml` version-only skip logic.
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
