# [S] Fix failing Nightly Windows job and isolate 120-minute Kani runs

## Goal

`.github/workflows/nightly.yml` stops failing on `Windows` after 17 seconds and stops burning two hours every night on unchanged `Kani` proofs: the `Windows` job extracts both its tools and `quest` reliably, and the 120-minute `Kani` job moves out of `nightly.yml` onto a path-filtered `main` workflow so unchanged nights skip `kodecs-h264` proofs.

Non-goals: migrating Nightly's mbx setup to `setup-mbx` OIDC (owned by [ci-setup-mbx](/quest/m1/ci-setup-mbx.md)), or pruning/sharding the `Rust benchmarks` job (owned by [bench-nightly](/quest/m1/bench-nightly.md) / open PR [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), adopting `swole bench --shard` from merged [kixel-ai/swole#263](https://github.com/kixel-ai/swole/pull/263)).

## Plan

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Scope this quest to fixing Windows ZIP extraction and moving `Kani` onto a path-filtered `main` workflow, leaving paired `Rust benchmarks` sharding and its 60-minute budget to [bench-nightly](/quest/m1/bench-nightly.md) via merged [kixel-ai/swole#263](https://github.com/kixel-ai/swole/pull/263) (`swole bench --shard`) (rejected: pruning or splitting Nightly benchmark groups here, which contradicts the settled keep-all-187-cases decision on [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177#issuecomment-7462563180); temporarily switching Nightly `bench` to head-only here).

Evidence from scheduled Nightly run `48417103015` (2026-12-09, 125m40s total, conclusion `failure`):
- `Windows` failed after 17s: `taiki-e/install-action` failed with `unzip: command not found` while extracting `just@1.59.0`; the next step (`Install quest`, `nightly.yml:292`) also runs `unzip -q quest.zip` and fails identically without `unzip`.
- `Kani` ran 120m (`22:15:19Z` to `00:15:15Z`, 163 harnesses at 2 concurrent jobs) even with no `kodecs-h264` changes since the previous run.

Coordinate with open PRs [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226), [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209), and [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), plus [ci-setup-mbx](/quest/m1/ci-setup-mbx.md).

Implementation guidance:

- Fix both Windows ZIP extractions in `nightly.yml`: either put `unzip` on `PATH` before `taiki-e/install-action` so both `install-action` and `Install quest` (`nightly.yml:292`) succeed, or replace both extractions with Windows-native tools (for example `tar -xf` / PowerShell `Expand-Archive` for `quest.zip` alongside a tool installer that needs no `unzip`). Verify `Windows` completes `just ci` on a `workflow_dispatch` run.
- Move `Kani` out of `nightly.yml` into its own read-only hosted workflow (`.github/workflows/kani.yml`) triggered on `on: push: branches: [main]` with a narrow `paths:` filter covering `kodecs-h264/src/**`, `nix/kani.nix`, and `.github/workflows/kani.yml`, plus `workflow_dispatch` (with `concurrency` coalescing queued runs on `main`). Optionally shard the 163 harnesses across a hosted matrix if a single proof run still needs faster turnaround.
- Validate via `actionlint`, `quest check`, and a `workflow_dispatch` run confirming `Windows` and the non-`bench` Nightly jobs pass and `.github/workflows/kani.yml` runs cleanly.

## Related

- [Adopt kixel-ai/quest's shared setup-mbx action on Nightly](/quest/m1/ci-setup-mbx.md) - eliminates cold compiles on hosted Nightly jobs
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - owns `nightly.yml`'s `bench` sharding and regression reporting
