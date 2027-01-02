# [XS] Retire duplicate Nightly Reference decoders job

## Goal

Eliminate the duplicate `Reference decoders` job in `.github/workflows/nightly.yml`
(~1.54 runner-h/wk) with **zero coverage reduction**.

The rest of the original quest (splitting `[tests.reference]` into disjoint
`[tests.reference-h264]` and `[tests.reference-h265]` `tier = "gate"` tasks,
deduplicating native `parity.sh` builds, isolating cached `[tests.wasm-parity]`
at `opt-level = 2`, and tuning `[profile.dev.package]` opt-levels) landed
separately because workflow edits require maintainer approval.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` CPU-first CI audit):

- ✅ **Retire `Nightly / Reference decoders` (`jobs.reference` in
  `.github/workflows/nightly.yml`)** — explicitly superseding the non-goal in
  `195dd52b^:quest/m1/merge-queue-reference-gate.md` that kept a separate
  `Reference decoders` job alongside `Full Linux gate`. `Nightly / Full Linux
  gate` (`jobs.gate`) runs `just ci --all --no-cache --no-phases` uncached on
  the exact same `public-async` self-hosted runner labels and executes both
  `reference-h264` and `reference-h265` in full, so removing `jobs.reference`
  keeps 100% equivalent daily backstop coverage without running the reference
  suite twice.

1. Remove `jobs.reference` from `.github/workflows/nightly.yml`.
2. Move or inline the shared YAML anchors currently defined inside
   `jobs.reference` (`&linux-runner`, `&checkout`, `&install-nix`,
   `&restore-inputs`, `&restore-h265`, `&hydrate-h265`, `&hosted-mbx`,
   `&local-mbx`, `&prepare-cache`, `&cargo-shim`, `&stage-h265`, `&save-h265`)
   into `jobs.gate` (their sole remaining consumer) and update the top-of-file
   comment if it still mentions the retired job.
3. Keep `just reference` intact in `just/gate.just` (it still runs both
   `reference-h264` and `reference-h265` for local use and any docs/workflow
   references).
4. Verify YAML validity and run `nix develop --command just lint` (confirming
   `report.yml`/`alert.yml` workflow checks still pass).

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves zero-failure `miri-rattle-*` and `rattle-package` to `tier = "nightly"`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into per-domain modules
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - upgrades Android check to `clippy` and adds ARM64 queue x86-64 `mir2rs_test_sets` check
