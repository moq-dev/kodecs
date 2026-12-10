# [XS] Remove duplicate inline mbx gc from queue-build.yml

## Goal

`.github/workflows/queue-build.yml` stops running a redundant third `mbx gc` inline during `Prepare the cache` on every merge-group build, relying on the runner's existing job-boundary sweeps (`ACTIONS_RUNNER_HOOK_JOB_STARTED` and `ACTIONS_RUNNER_HOOK_JOB_COMPLETED`) so cache eviction never runs mid-build and never duplicates work inside the job steps.

Non-goals: switching `queue-build.yml` from `backend: local` to `backend: remote` (owned by open PR [moq-dev/kodecs#228](https://github.com/moq-dev/kodecs/pull/228)) or unpinning `mbx` `2.0.0` (owned by open PR [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226)).

## Plan

Evidence and verification:
- In `kixel-ai/dotfiles` (`ci-slot/guest.nix:22-34, 127-128`), every cached self-hosted runner slot (`fedora`, `desktop`, and `nixos` slots serving the `public` runner group) already executes `timeout --kill-after=10s 2m mbx gc` via `ACTIONS_RUNNER_HOOK_JOB_STARTED` (`Set up runner`) and `ACTIONS_RUNNER_HOOK_JOB_COMPLETED` (`Complete runner`) with `gc.auto = false` during the job itself.
- That makes the inline `mbx gc` in `.github/workflows/queue-build.yml`'s `Prepare the cache` step a redundant third sweep right after `Set up runner` already swept (1s on steady-state run `48612696787`, and unbounded when cache size crosses the eviction threshold).

Coordinate with open PRs [moq-dev/kodecs#228](https://github.com/moq-dev/kodecs/pull/228), [moq-dev/kodecs#226](https://github.com/moq-dev/kodecs/pull/226), and [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209) (cost audit).

Implementation guidance:

- Confirm every active `public` runner slot (`fedora`, `desktop`, and `nixos`) runs `ci-cache-gc.sh` on job boundaries; if any legacy slot lacks the hook, leave the inline sweep until that slot migrates.
- In `.github/workflows/queue-build.yml`'s `Prepare the cache` step, delete the inline `mbx gc` line and update the comment above it to explain that the runner's `ACTIONS_RUNNER_HOOK_JOB_STARTED` / `ACTIONS_RUNNER_HOOK_JOB_COMPLETED` hooks sweep between jobs while `gc.auto = false` prevents mid-build eviction. Keep the `mbx-versions` stamp cleanup and the `gc.auto == false` check.
- Validate with `actionlint`, `quest check`, and compare `Prepare the cache` and end-to-end job timings (including `Set up runner` / `Complete runner`) on the next merge-group run.

## Related

- [Adopt quest.toml content-addressed task caching](/quest/m0/quest-toml-task-cache.md) - skips unchanged queue tasks
- [Audit build and CI cost](/quest/m2/audit-cost.md) - cost audit tracking merge-queue latency
