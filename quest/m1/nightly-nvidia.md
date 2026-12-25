# [S] Run the NVIDIA tests every night

## Goal

`just nvidia` runs on a real GPU against `main` every night, and on demand from
the Actions tab. Pull requests never reach the GPU runner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Schedule both the NVIDIA and VA-API tests (rejected: NVIDIA only; leaving
  both to whoever remembers).

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Land the `workflow_dispatch`-only `.github/workflows/nvidia.yml` first in [gpu-nightly-workflows](/quest/m0/gpu-nightly-workflows.md) to break the GitHub runner-group deadlock, leaving this quest to turn on an off-peak nightly `schedule:` and add `nvidia.yml` to `.github/workflows/report.yml` once `dotfiles#1321` admits it and a manual dispatch passes.

Check that a manual dispatch passes on `main` and that the job fails when the driver is missing, then add an off-peak `schedule:` trigger to `.github/workflows/nvidia.yml` (the single `public-nvidia` slot runs one job at a time) and add its `name:` to `.github/workflows/report.yml`, which `just lint` enforces.

## Required

- [Land manual-only GPU workflows](/quest/m0/gpu-nightly-workflows.md) - lands `.github/workflows/nvidia.yml` on `main` so `dotfiles#1321` can allowlist it

## Waiting

- kixel-ai/dotfiles: [allow this repository's `nvidia.yml` on the NVIDIA runner](https://github.com/kixel-ai/dotfiles/issues/1321). Clear when the issue is closed, the runner host has deployed it, and a manual `workflow_dispatch` on `main` succeeds.

## Related

- [Nightly VA-API tests](/quest/m1/nightly-vaapi.md)
