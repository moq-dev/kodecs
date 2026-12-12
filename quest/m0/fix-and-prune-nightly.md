# [XS] Fix failing Nightly Windows job

## Goal

`.github/workflows/nightly.yml` stops failing on `Windows` after 17 seconds: the `Windows` job extracts both its tools and `quest` reliably and completes `just ci`.

Non-goals: removing the 120-minute `Kani` job (owned by [drop-kani](/quest/m0/drop-kani.md)), migrating Nightly's mbx setup to `setup-mbx` OIDC (owned by [ci-setup-mbx](/quest/m1/ci-setup-mbx.md)), or sharding the `Rust benchmarks` job (owned by [bench-nightly](/quest/m1/bench-nightly.md) / open PR [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), adopting `swole bench --shard` from merged [kixel-ai/swole#263](https://github.com/kixel-ai/swole/pull/263)).

## Plan

Settled (2026-12-10, `/quest-plan` scope audit, superseding the earlier Kani-isolation half of this quest):

- ✅ Narrow this quest to fixing Windows ZIP extraction in `nightly.yml` and split Kani removal into [drop-kani](/quest/m0/drop-kani.md) (rejected: moving Kani to a path-filtered `.github/workflows/kani.yml` workflow, since Kani itself is being deleted).

Evidence from scheduled Nightly run `48417103015` (2026-12-09, conclusion `failure`):
- `Windows` failed after 17s: `taiki-e/install-action` failed with `unzip: command not found` while extracting `just@1.59.0`; the next step (`Install quest`, `nightly.yml:292`) also runs `unzip -q quest.zip` and fails identically without `unzip`.

Coordinate with open PRs [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209) and [moq-dev/kodecs#177](https://github.com/moq-dev/kodecs/pull/177), plus [drop-kani](/quest/m0/drop-kani.md) and [ci-setup-mbx](/quest/m1/ci-setup-mbx.md).

Implementation guidance:

- Fix both Windows ZIP extractions in `nightly.yml`: either put `unzip` on `PATH` before `taiki-e/install-action` so both `install-action` and `Install quest` (`nightly.yml:292`) succeed, or replace both extractions with Windows-native tools (for example `tar -xf` / PowerShell `Expand-Archive` for `quest.zip` alongside a tool installer that needs no `unzip`). Verify `Windows` completes `just ci` on a `workflow_dispatch` run.
- Validate via `actionlint`, `quest check`, and a `workflow_dispatch` run confirming `Windows` passes.

## Related

- [Remove Kani proofs and Nightly Kani job](/quest/m0/drop-kani.md) - removes the `Kani` job from `.github/workflows/nightly.yml`
- [Adopt kixel-ai/quest's shared setup-mbx action on Nightly](/quest/m1/ci-setup-mbx.md) - eliminates cold compiles on hosted Nightly jobs
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - owns `nightly.yml`'s `bench` sharding and regression reporting
