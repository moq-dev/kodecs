# [M] Fail Nightly on verified benchmark regressions

## Goal

The Nightly benchmark job upgrades to `swole 0.2.0` (CLI and workspace crates
together), finishes the full paired benchmark suite within its 60-minute hosted
runner budget, and fails when `swole`'s schema v3 report records a `slower`
verdict against the previous scheduled tree, listing affected benchmarks and
their head/base timing ratios and 95% intervals in the job summary. Non-goals:
gating `encode-bench`, moving `bench` onto self-hosted runners, switching
Nightly to `swole sim`, or relaxing exact `swole` crate pins (tracked
separately in [moq-dev/kodecs#258](https://github.com/moq-dev/kodecs/issues/258)
once the release after `0.2.0` ships wire protocol versioning).

## Plan

Settled (2026-12-06, maintainer on [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177#issuecomment-7462563180)):

- ✅ Keep the full active benchmark suite (all decoder, Opus, and RTMP cases,
  plus any new workspace benchmarks added on `main` except `encode-bench`) and
  verify a full paired hosted run fits within the job budget rather than
  pruning to RTMP first.

Settled (2026-12-12, `/quest-plan`, superseding the stale `--shard` / `0.1.1`
plan in [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177)):

- ✅ Upgrade to `swole 0.2.0` and keep paired wall-clock `swole bench` on
  Nightly (schema v3, failing on `verdict == "slower"`), re-measuring
  single-runner runtime without the deleted A/A calibration pass before adding
  dynamic `--benchmarks` matrix sharding if the suite still exceeds 60 minutes
  (rejected: switching Nightly to deterministic `swole sim` instruction counts;
  dropping Nightly benchmarks).

Context from upstream `kixel-ai/swole` `swole-v0.2.0` (`59ad9a2`):

- `swole 0.2.0` removed `--shard` and deleted the 8×/1× A/A noise calibration
  pass and per-suite Bonferroni split ([kixel-ai/swole#324](https://github.com/kixel-ai/swole/pull/324))
  — the ~30× overhead that caused seven consecutive scheduled Nightly `bench`
  runs to time out at 60 minutes (latest:
  [run 49037243014](https://github.com/moq-dev/kodecs/actions/runs/49037243014)).
- `bench --report` is now `schema_version == 3`, dropping `change.cutoff` and
  per-benchmark `noise`; every paired change carries `change.verdict` (`slower`
  when `lower > 1.02`, `faster` when `upper < 0.98`, else `unchanged`).
- Wire protocol versioning ([kixel-ai/swole#342](https://github.com/kixel-ai/swole/pull/342))
  landed 7 commits after `swole-v0.2.0`, so keep exact `=0.2.0` crate pins
  locked to `swole-v0.2.0` in `flake.nix` until the next `swole` release
  (leaving [moq-dev/kodecs#258](https://github.com/moq-dev/kodecs/issues/258)
  open).

Implementation:

- Bump `flake.nix` / `flake.lock`'s `swole` CLI pin to `swole-v0.2.0`
  (`59ad9a247c05bc5c10a766123898c0309d977a58`) and update all workspace `swole`
  crate pins (`kodecs-h264-reference`, `kodecs-opus-harness`, `kodecs-rtmp`,
  plus `kodecs-h264` if [moq-dev/kodecs#265](https://github.com/moq-dev/kodecs/pull/265)
  has landed) to `=0.2.0` together.
- Update `.github/workflows/nightly.yml`'s report reader to require
  `schema_version == 3`, `mode == "bench"`, and nonempty `benchmarks`, read
  `change.verdict`, summarize every `slower` regression (with `value`, `lower`,
  and `upper`) in `$GITHUB_STEP_SUMMARY`, and fail the job when any paired
  benchmark has `verdict == "slower"` or a malformed paired record.
- Discover the full active benchmark list dynamically via `swole list` (do not
  hardcode case counts, which grow as new benches like `#265` land). Time a
  full paired hosted run on `swole 0.2.0`:
  - If one hosted runner finishes comfortably inside the 60-minute budget, keep
    a single job.
  - If it still approaches or exceeds 60 minutes, distribute the dynamic
    `swole list` output across a hosted matrix via `--benchmarks` (safe now
    that per-suite Bonferroni is gone), merge/check all shard reports in a
    fan-in job, and verify 100% coverage of discovered benchmarks.
- Validate the replacement workflow and report step with:
  - A/A (identical build) passing with zero `slower` verdicts;
  - an intentional slowdown failing the job and listing the regressed case in
    the summary;
  - complete coverage accounting against `swole list`, plus `actionlint` and
    `nix develop --command just ci`.
