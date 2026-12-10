# [S] Fix failing Nightly Windows and bench jobs and isolate 120-minute Kani runs

## Goal

`.github/workflows/nightly.yml` finishes green well under an hour instead of failing after 97 to 125 minutes: the `Windows` job extracts both its tools and `quest` reliably, `Rust benchmarks` finishes within its timeout, and the 120-minute `Kani` job moves out of `nightly.yml` onto a path-filtered `main` workflow so unchanged nights stop burning two hours on `kodecs-h264` proofs.

Non-goals: migrating Nightly's mbx setup to `setup-mbx` OIDC (owned by [ci-setup-mbx](/quest/m1/ci-setup-mbx.md)) or failing Nightly on benchmark regressions (owned by [bench-nightly](/quest/m1/bench-nightly.md) / open PR [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177)).

## Plan

Evidence from scheduled Nightly run `48417103015` (2026-12-09, 125m40s total, conclusion `failure`):
- `Windows` failed after 17s: `taiki-e/install-action` failed with `unzip: command not found` while extracting `just@1.59.0`; the next step (`Install quest`, `nightly.yml:292`) also runs `unzip -q quest.zip` and fails identically without `unzip`.
- `Rust benchmarks` hit `timeout-minutes: 60` and was cancelled (`22:15:41Z` to `23:15:51Z`).
- `Kani` ran 120m (`22:15:19Z` to `00:15:15Z`, 163 harnesses at 2 concurrent jobs) even with no `kodecs-h264` changes since the previous run.

Coordinate with open PRs [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226), [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209), and [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), plus [ci-setup-mbx](/quest/m1/ci-setup-mbx.md).

Implementation guidance:

- Fix both Windows ZIP extractions in `nightly.yml`: either put `unzip` on `PATH` before `taiki-e/install-action` so both `install-action` and `Install quest` (`nightly.yml:292`) succeed, or replace both extractions with Windows-native tools (for example `tar -xf` / PowerShell `Expand-Archive` for `quest.zip` alongside a tool installer that needs no `unzip`). Verify `Windows` completes `just ci` on a `workflow_dispatch` run.
- Fix `Rust benchmarks` timeout: inspect why the `bench` job exceeded 60 minutes (cold compile + baseline rebuild + benchmark suite), prune or split slow benchmark groups, and coordinate with [ci-setup-mbx](/quest/m1/ci-setup-mbx.md) so `bench` finishes comfortably inside its 60-minute budget.
- Move `Kani` out of `nightly.yml` into its own read-only hosted workflow (`.github/workflows/kani.yml`) triggered on `on: push: branches: [main]` with a `paths:` filter covering `kodecs-h264/**`, `nix/kani.nix`, `flake.nix`, `flake.lock`, `Cargo.toml`, `Cargo.lock`, `justfile`, and `.github/workflows/kani.yml`, plus `workflow_dispatch` (with `concurrency` coalescing queued runs on `main`). Optionally shard the 163 harnesses across a hosted matrix if a single proof run still needs faster turnaround.
- Validate via `actionlint`, `quest check`, and a `workflow_dispatch` run of `nightly.yml` confirming all jobs finish green within an hour.

## Related

- [Adopt kixel-ai/quest's shared setup-mbx action on Nightly](/quest/m1/ci-setup-mbx.md) - eliminates cold compiles on hosted Nightly jobs
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - touches `nightly.yml`'s `bench` reporting step
