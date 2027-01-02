# [S] Move miri-rattle and rattle-package to Quest nightly tier with pre-release gating

## Goal

Cut per-PR and merge-queue CPU burn by ~40% on `just ci` by moving the two
heaviest zero-failure-to-date checks — all 14 `miri-rattle-*` suites (17.4
CPU-h / 27.9% of observed gate task CPU in the ~1.7 days since `#889` landed
on 2026-12-31, 0 failures across ~130 runs, up to 11.1 GiB RAM) and
`rattle-package` (8.3 CPU-h / 13.2% of observed gate task CPU in the ~5 days
since 2026-12-27, 0 failures across 32 local runs and 169 Release runs, cold
`-O3` rebuild with `MBX_DISABLE=1`) — from `tier = "gate"` to Quest's native
`tier = "nightly"` in `quest.toml`, while keeping fast fail-closed packaging
checks in `just lint`, full daily coverage in `Nightly / Full Linux gate`, and
mandatory pre-publish verification before any crates.io release so neither UB
nor broken archives can ever publish before Nightly.

Non-goals: moving `[tests.semver]` out of `tier = "gate"` or touching Nightly's
standalone strict `just semver` job (`semver` burned only 0.45 CPU-h since
`#863` on 2026-12-30 and stays blocking per the 2026-12-29
`mechanical-lints-and-semver-gate.md` decision and `quest/README.md`);
weakening FFI `miri-*` gates (`kodecs-vaapi`, `kodecs-nvenc`, `kodecs-pipewire`,
`kodecs-alsa`, `kodecs-v4l`, `kodecs-vkvideo`, `kodecs-mediacodec`,
`kodecs-videotoolbox` — they test handwritten `unsafe` and stay in
`tier = "gate"`); retiring `release-plz` (owned by
[replace-release-plz-with-snek-release](/quest/m2/rattle-advanced-features/replace-release-plz-with-snek-release.md));
or fixing `miri-vaapi` CPU and FFI Miri triggers (owned by
[cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-run`):

- ✅ Move both the 14 `miri-rattle-*` suites and `rattle-package` from
  `tier = "gate"` to `tier = "nightly"`, and require both to pass before any
  crates.io publish. This supersedes the 2026-12-29 maintainer decision in
  `miri-mir2rs-and-32bit-tests.md` that put `miri-rattle-*` in the merge queue,
  and the 2026-12-30 triage decision for `#917` in
  `rattle-ci-scoping-and-caching.md` that kept `rattle-package` there.
  `semver`, FFI `miri-*` and the fast manifest lint stay in `tier = "gate"`
  (rejected: moving `rattle-package` only; keeping both in the merge queue).

Decided 2027-01-02 (orchestrator, `/quest-plan` audit of `#1026`/`#1050`/`#1051`):

- ✅ **Keep all 8 maintainer-named FFI `miri-*` suites (`kodecs-vaapi`,
  `kodecs-nvenc`, `kodecs-pipewire`, `kodecs-alsa`, `kodecs-v4l`,
  `kodecs-vkvideo`, `kodecs-mediacodec`, `kodecs-videotoolbox`) intact in
  `tier = "gate"`, move `miri-mediafoundation` (omitted from the maintainer's
  FFI gate list; compiles zero Linux FFI) to `tier = "nightly"` alongside the
  14 `miri-rattle-*` suites, and place any newly split `mir2rs`-only Rattle
  Miri suites from `m2/hw-portable-cores/` in `tier = "nightly"` + mandatory
  pre-publish in `.github/workflows/release.yml`** (rejected: moving
  `kodecs-videotoolbox` out of `tier = "gate"` without a maintainer decision;
  keeping Linux-zero-FFI `miri-mediafoundation` or new `mir2rs`-only hardware
  Rattle suites in `tier = "gate"`).

1. **Re-tier `quest.toml` tasks and remove unnecessary `cpu_features`**:
   - Change `tier = "gate"` → `tier = "nightly"` (with `cache = true` so
     deterministic `main` Nightly passes can serve `release-gate` per
     `kixel-ai/quest` `docs/caching.md`) for:
     - `[tests.rattle-package]` (`quest.toml:65-83`), also removing
       `cpu_features = true` (offline `.crate` packaging verifies archive
       completeness, not host ISA dispatch).
     - All 14 `[tests.miri-rattle-*]` tasks (`quest.toml:252-361`).
     - `[tests.miri-mediafoundation]` (`quest.toml:203-209`), which compiles
       zero Windows COM FFI on Linux; note it also executes handwritten
       `policy.rs` and `filling_initializes_every_byte_or_fails` (`unsafe {
       byte.assume_init() }` in `kodecs-mediafoundation/src/test.rs:285-295`),
       so either keep that tiny handwritten `fill` test in `tier = "gate"` or
       explicitly accept Nightly + mandatory pre-publish coverage for it. This
       quest owns `[tests.miri-mediafoundation]`'s final `tier` and `cache`
       setting (coordinating with
       [fix-rattle-package-bench-size-and-tooling-crutches](/quest/m1/fix-rattle-package-bench-size-and-tooling-crutches.md)).
   - Keep all 8 maintainer-named FFI `miri-*` tasks (`vaapi`, `nvenc`,
     `pipewire`, `alsa`, `v4l`, `vkvideo`, `mediacodec`, `videotoolbox`) in
     `tier = "gate"`; future `m2/hw-portable-cores/` PRs keep handwritten FFI
     Miri in `tier = "gate"` and put separate `mir2rs`-only Rattle Miri tasks
     in `tier = "nightly"`.
   - Remove `cpu_features = true` from `[tests.doctest]` (`quest.toml:151-160`)
     so doctest passes share across hosts with different CPU feature sets.
   - Keep `[tests.semver]` (`quest.toml:162-170`) in `tier = "gate"` and keep
     Nightly's standalone no-argument `semver` job untouched.
   - Note in root `snek.toml` comments that `snek` pin bumps (changing `mir2rs`
     codegen) must run `just ci --tier nightly` before landing.
2. **Teach `just ci` to honor `--tier`, wire `Nightly / Full Linux gate`, and
   close the pre-publish gap**:
   - In `just/gate.just:1013-1033`, default to `--tier gate` only when the
     caller passes no `--tier` argument (`--tier` / `--tier=*`), so
     `just ci --tier nightly ...` works cleanly without duplicate flags.
   - In `.github/workflows/nightly.yml:382`, update `Full Linux gate` to run
     `just ci --tier nightly --all --no-cache --no-phases` (which includes
     every `gate` + `nightly` task).
   - Ensure pre-release verification in `.github/workflows/release.yml` (on
     untagged release commits before `publish` runs) **mandatorily** exercises
     both `verify-rattle-package` and all `miri-rattle-*` / hardware-Rattle
     nightly Miri suites for the crates being published in the **same PR**
     (essential while Nightly reliability in `#1003` is being hardened), so a
     regression landed after the last Nightly can never publish to crates.io
     unchecked.
3. **Add fast packaging-manifest lint in `just lint` and update `just/invariants.py`**:
   - In `just/invariants.py` (and `just/invariants_test.py`):
     - Update `miri_errors()` (`just/invariants.py:162-186`) to support the
       handwritten-FFI (`tier == "gate"`) vs `mir2rs`-only (`tier == "nightly"`)
       split for hardware crates with `.rt` cores (replacing the one-combined-gate
       assumption) while keeping mechanical enforcement that every Rattle crate
       stays covered by Miri.
     - Verify every publishable Rattle crate's `Cargo.toml` `package.include`
       (when present) includes `/snek.toml`, `/mir/rpkg.sha256`, `/specs/**`,
       `/mir/sources.sha256`, and `/proofs/**` when present (coordinate with
       [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md)).
4. **Verification**:
   - Run `nix develop --command just lint` (verifying `just/invariants_test.py`
     and `just/invariants.py`).
   - Verify `quest test --tier gate --all --json` excludes the re-tiered tasks
     while `quest test --tier nightly --all --json` includes them plus all
     `gate` tasks, and `semver` remains in `tier = "gate"`.
   - Run `nix develop --command just ci` and confirm `quest check` passes.

## Hosts

- linux - run `quest check`, `quest test --json`, `just lint`, and `just ci`.

## Related

- [fix-nightly-reliability-and-fail-closed-cancel](/quest/m0/fix-nightly-reliability-and-fail-closed-cancel.md) - restores reliable Nightly runs (`#1003`) alongside this PR's mandatory pre-publish gate
- [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md) - moves `Release / verify-rattle-package` off every `main` push to release commits
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - cuts full-workspace invalidation frequency in `quest.toml`
- [cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md) - optimizes the remaining blocking FFI Miri gates
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - also touches `just/invariants.py:miri_errors()`
