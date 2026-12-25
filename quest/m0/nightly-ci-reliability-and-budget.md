# [S] Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget

## Goal

Restore Nightly to green by selecting the latest passing benchmark baseline instead of any preceding scheduled run, sync stale action pins in the benchmark shard job, gate Nightly benchmark shards on codec/benchmark source changes since that baseline, stagger `fuzz.yml` off `07:00 UTC` with Dependabot cooldown, and cap `opus_encode` fuzzing to 300 s with weekly corpus minimization. Leaves benchmark regression failure gating out of scope until `kixel-ai/swole#434` is fixed.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Fix Nightly baseline poisoning ([moq-dev/kodecs#507](https://github.com/moq-dev/kodecs/issues/507)), sync stale `bench` action pins, gate Nightly benchmark shards on codec changes, and cap `opus_encode` fuzzing to 300 s with weekly corpus minimization ([moq-dev/kodecs#538](https://github.com/moq-dev/kodecs/issues/538)) (rejected: fixing only the red streak without `#538`; splitting `opus_encode` across 3×300 s shards; keeping `opus_encode` at 1500 s).

Culprit: [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177) added `bench-plan`'s baseline lookup without filtering for a passing benchmark run, so one broken commit (`bc7742b7`, fixed by [moq-dev/kodecs#504](https://github.com/moq-dev/kodecs/pull/504)) kept failing every subsequent scheduled Nightly (`51358893285`, `51395707961`, `51606926129`).

- In `.github/workflows/nightly.yml`:
  - Update `bench-plan`'s `Find previous scheduled Nightly` step to pick the newest scheduled run on `main` whose `Report Rust benchmarks` job concluded `success` (falling back to single-tree measurement when none exists or when `swole`'s major/minor protocol changed).
  - Gate the `bench` matrix shards (and `bench-report`) so unchanged nights skip benchmarking when no codec, harness, reference, `Cargo.toml`/`Cargo.lock`, `inputs.txt`, or `flake.*` path changed between the passing baseline and `HEAD` (keep manual `workflow_dispatch` able to run benchmarks unconditionally).
  - Sync `bench`'s stale `cachix/install-nix-action` (`v32.1.0` → `v32.1.1`) and `kixel-ai/quest/.github/actions/setup-mbx` (`v0.39.20` → `v0.39.22`) pins to match the rest of `nightly.yml`.
- In `.github/workflows/fuzz.yml` and `.github/dependabot.yml` (folded from dropped `fuzz-release-workflow-efficiency`, decided 2026-12-25, afk, `/quest-afk`):
  - Change `opus_encode`'s `-max_total_time` from `1500` to `300`, matching all 26 sibling targets.
  - Run `Minimize corpus` weekly (for example on Mondays, or on `workflow_dispatch`) instead of on every daily run, while continuing to save/restore the corpus cache daily.
  - Stagger `fuzz.yml`'s daily cron off `07:00 UTC` (away from Nightly) and add a 3–7 day Dependabot cooldown in `.github/dependabot.yml`.
- Validate the baseline-selection jq/shell logic against real completed Nightly runs via `gh api` (confirming it skips `51358893285`/`51395707961`/`51606926129` and selects `51308499687`), and run `nix develop --command just ci`.

## Closes

- [#507](https://github.com/moq-dev/kodecs/issues/507)
- [#538](https://github.com/moq-dev/kodecs/issues/538)

## Related

- [#469](https://github.com/moq-dev/kodecs/issues/469) - auto-closes via `report.yml` when Nightly next passes
