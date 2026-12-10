# [S] Fix failing Nightly Windows and bench jobs and scope 120-minute Kani runs

## Goal

`.github/workflows/nightly.yml` finishes green well under an hour instead of failing after 97 to 125 minutes: the `Windows` job installs its tools reliably, `Rust benchmarks` finishes within its timeout, and `Kani` stops burning 120 minutes every night when `kodecs-h264` kernels have not changed.

Non-goals: migrating Nightly's mbx setup to `setup-mbx` OIDC (owned by [ci-setup-mbx](/quest/m1/ci-setup-mbx.md)) or failing Nightly on benchmark regressions (owned by [bench-nightly](/quest/m1/bench-nightly.md) / open PR [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177)).

## Plan

Evidence from scheduled Nightly run `48417103015` (2026-12-09, 125m40s total, conclusion `failure`):
- `Windows` failed after 17s: `taiki-e/install-action` failed with `unzip: command not found` while extracting `just@1.59.0`.
- `Rust benchmarks` hit `timeout-minutes: 60` and was cancelled (`22:15:41Z` to `23:15:51Z`).
- `Kani` ran 120m (`22:15:19Z` to `00:15:15Z`, 163 harnesses at 2 concurrent jobs) even with no `kodecs-h264` changes since the previous run.

Coordinate with open PRs [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226), [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209), and [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), plus [ci-setup-mbx](/quest/m1/ci-setup-mbx.md).

Implementation guidance:

- Fix `Windows`: ensure `unzip` is available (or install `just` via a method/action or `tar`/PowerShell-compatible installer that does not rely on Git Bash lacking `unzip`), and verify `Windows` completes `just ci` on a `workflow_dispatch` run.
- Fix `Rust benchmarks` timeout: inspect why the `bench` job exceeded 60 minutes (cold compile + baseline rebuild + benchmark suite), prune or split slow benchmark runs, and rely on shared caching ([ci-setup-mbx](/quest/m1/ci-setup-mbx.md)) so `bench` finishes comfortably inside its budget.
- Prune/scope `Kani`: skip `kani` on scheduled runs when neither `kodecs-h264/`, `nix/kani.nix`, `flake.lock`, nor `Cargo.lock` changed since the last green Kani run on `main` (always running on `workflow_dispatch`), and/or shard the 163 harnesses across a hosted matrix so when Kani does run, wall time drops from 120 minutes to ~30 minutes.
- Validate via `actionlint` and a `workflow_dispatch` run of `nightly.yml` confirming all jobs finish green within budget.

## Related

- [Adopt kixel-ai/quest's shared setup-mbx action on Nightly](/quest/m1/ci-setup-mbx.md) - eliminates cold compiles on hosted Nightly jobs
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - touches `nightly.yml`'s `bench` reporting step
