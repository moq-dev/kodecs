# [S] Run the NVIDIA tests every night

## Goal

`just nvidia` runs on a real GPU against `main` every night, and on demand from
the Actions tab. Pull requests never reach the GPU runner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Schedule both the NVIDIA and VA-API tests (rejected: NVIDIA only; leaving
  both to whoever remembers).

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Keep `nvidia.yml` manual-only until the runner is provisioned and a dispatch passes on `main`.

Check that a manual dispatch passes on `main` and that the job fails when the driver is missing, then add an off-peak `schedule:` trigger to `.github/workflows/nvidia.yml` (the single `public-nvidia` slot runs one job at a time) and add its `name:` to both `.github/workflows/report.yml` and `.github/workflows/alert.yml`, which `just lint` enforces.

## Waiting

- kixel-ai/dotfiles: [allow this repository's `nvidia.yml` on the NVIDIA runner](https://github.com/kixel-ai/dotfiles/issues/1321). Clear when the issue is closed, the runner host has deployed it, and a manual `workflow_dispatch` on `main` succeeds.

## Related

- [Nightly VA-API tests](/quest/m1/nightly-vaapi.md)
