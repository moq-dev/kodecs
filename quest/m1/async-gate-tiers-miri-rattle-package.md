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

This quest proposes superseding two prior decisions — the 2026-12-29 maintainer
decision in `miri-mir2rs-and-32bit-tests.md` (which placed `miri-rattle-*` in
the merge queue) and the 2026-12-30 triage decision for `#917` in
`rattle-ci-scoping-and-caching.md` (which kept `rattle-package` in the merge
queue and `release.yml` for pre-landing/pre-publish offline archive
verification) — by moving both out of `tier = "gate"` into `tier = "nightly"`
plus mandatory pre-publish release verification, and therefore waits on the
`Maintainer:` decision below before implementation.

1. **Re-tier `quest.toml` tasks and remove unnecessary `cpu_features`**:
   - Per the maintainer's selection below, change `tier = "gate"` →
     `tier = "nightly"` (with `cache = true` so deterministic `main` Nightly
     passes can serve `release-gate` per `kixel-ai/quest` `docs/caching.md`)
     for:
     - `[tests.rattle-package]` (`quest.toml:65-83`), also removing
       `cpu_features = true` (offline `.crate` packaging verifies archive
       completeness, not host ISA dispatch).
     - All 14 `[tests.miri-rattle-*]` tasks (`quest.toml:252-361`), if the
       maintainer picks moving both.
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
     untagged release commits before `publish` runs) exercises both
     `verify-rattle-package` and (if `miri-rattle-*` moved to `nightly`)
     `miri-rattle-*` for the crates being published, so a regression landed
     after the last Nightly can never be published to crates.io unchecked.
3. **Add fast packaging-manifest lint in `just lint` and update `just/invariants.py`**:
   - In `just/invariants.py` (and `just/invariants_test.py`):
     - If `miri-rattle-*` moved to `tier = "nightly"`, update `miri_errors()`
       (`just/invariants.py:162-186`) so FFI `miri-*` tasks require
       `tier == "gate"` while Rattle `miri-rattle-*` tasks require
       `tier == "nightly"`, keeping mechanical enforcement that every Rattle
       crate stays covered by Miri.
     - Verify every publishable Rattle crate's `Cargo.toml` `package.include`
       (when present) includes `/snek.toml`, `/mir/rpkg.sha256`, `/specs/**`,
       and `/proofs/**` when present (coordinating cleanly with
       [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)
       and PR `#1005`).
4. **Verification**:
   - Run `nix develop --command just lint` (verifying `just/invariants_test.py`
     and `just/invariants.py`).
   - Verify `quest test --tier gate --all --json` excludes the re-tiered tasks
     while `quest test --tier nightly --all --json` includes them plus all
     `gate` tasks, and `semver` remains in `tier = "gate"`.
   - Run `nix develop --command just ci` and confirm `quest check` passes.

## Hosts

- linux - run `quest check`, `quest test --json`, `just lint`, and `just ci`.

## Waiting

- Maintainer: Supersede the 2026-12-29 `miri-mir2rs-and-32bit-tests.md` merge-queue decision and the 2026-12-30 `#917` (`rattle-ci-scoping-and-caching.md`) decision keeping `rattle-package` in the queue, and move `miri-rattle-*` (17.4 CPU-h in ~1.7d since `#889`, 0 failures across ~130 runs, up to 11.1 GiB RAM) and/or `rattle-package` (8.3 CPU-h local + 23.7 runner-h in Release over ~5d, 0 failures across 201 runs) from `tier = "gate"` to `tier = "nightly"` plus mandatory pre-publish release gating (keeping `semver`, FFI `miri-*`, and fast manifest linting in `tier = "gate"`):
  - Move both `miri-rattle-*` and `rattle-package` to `nightly` + pre-release gating (Recommended) - reclaims ~41% of observed `just ci` CPU and cuts full-gate RAM spikes while preventing any crates.io publish without both passing
  - Move `rattle-package` only to `nightly` + pre-release gating - keeps `miri-mir2rs-and-32bit-tests.md` blocking on every PR while saving 13% of gate CPU from cold `-O3` archive rebuilds
  - Keep both in `tier = "gate"` and drop this quest - preserves immediate per-PR queue rejection at the current ~25+ CPU-h/week cost

## Related

- [scope-release-workflow-and-parallelize-proving](/quest/m1/scope-release-workflow-and-parallelize-proving.md) - moves `Release / verify-rattle-package` off every `main` push to release commits
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - cuts full-workspace invalidation frequency in `quest.toml`
- [cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md) - optimizes the remaining blocking FFI Miri gates
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - also updates Rattle crate `Cargo.toml` `include` lists
- [#1005](https://github.com/moq-dev/kodecs/pull/1005) - open PR whose `ci-and-invariants-hardening.md` also touches `just/invariants.py:miri_errors()`
