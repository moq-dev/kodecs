# [S] Land manual-only nvidia.yml and vaapi.yml to break the GPU runner deadlock

## Goal

Land `workflow_dispatch`-only `.github/workflows/nvidia.yml` and `.github/workflows/vaapi.yml` on `main` (without a `schedule:` trigger yet) so `kixel-ai/dotfiles` can add `moq-dev/kodecs` to the `public-nvidia` runner group and provision the `public-vaapi` runner group on `desktop`. Turning on nightly schedules and `report.yml` monitoring stays in [nightly-nvidia](/quest/m1/nightly-nvidia.md) and [nightly-vaapi](/quest/m1/nightly-vaapi.md).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Break the circular wait between `kodecs` and `dotfiles` by landing manual-only `nvidia.yml` and `vaapi.yml` first, then reversing the wait in `quest/m1/nightly-{nvidia,vaapi}.md` (rejected: keeping both quests deadlocked on `dotfiles#1321`/`#1322`, which GitHub's runner-group API rejects until the workflow files exist on `main`).

Both workflows must follow repository security and runner-allowlist rules:

- `.github/workflows/nvidia.yml` (exact filename required by `dotfiles`' allowlist):
  - `on: workflow_dispatch:` only (no `schedule:`, so no jobs queue before the runner group admits this repo and `just lint`'s `report.yml` schedule check stays green).
  - `runs-on: [self-hosted, public-nvidia, nixos]`, guarded to `github.repository == 'moq-dev/kodecs' && github.ref == 'refs/heads/main'` (omitting `event_name == 'workflow_dispatch'` so `m1` adding `schedule:` runs rather than silently skipping) plus a case-sensitive shell check on `$GITHUB_REF == 'refs/heads/main'` before checkout (matching `queue-build.yml`).
  - `permissions: contents: read`, `persist-credentials: false`, no secrets, explicit `timeout-minutes`.
  - Follow `moq-dev/moq`'s `.github/workflows/queue-nvidia.yml` for Nix/cache setup and run `just nvidia` (ensuring a missing driver fails rather than passing with zero tests).
- `.github/workflows/vaapi.yml` (exact filename required by `dotfiles`' allowlist):
  - `on: workflow_dispatch:` only, `runs-on: [self-hosted, public-vaapi, desktop]`, same `main` guards (no `event_name` restriction), `permissions: contents: read`, `persist-credentials: false`, no secrets, and explicit `timeout-minutes` so a hung GPU driver cannot hold the runner.
  - Add `pkgs.libva-utils` to `devShells.vaapi` in `flake.nix` and print each Intel/AMD render node's VA-API driver version (`vainfo --display drm --device <node>`) before running `just vaapi`.
- Verify workflow syntax, `just lint`, and `just ci` locally (and `vainfo` + `just vaapi` on `desktop` or `fedora` if available).

## Closes

- [#437](https://github.com/moq-dev/kodecs/issues/437)
- [#438](https://github.com/moq-dev/kodecs/issues/438)

## Related

- [Run the NVIDIA tests every night](/quest/m1/nightly-nvidia.md) - enables the nightly schedule and `report.yml` watch once `dotfiles#1321` lands
- [Run the VA-API tests every night](/quest/m1/nightly-vaapi.md) - enables the nightly schedule and `report.yml` watch once `dotfiles#1322` lands
