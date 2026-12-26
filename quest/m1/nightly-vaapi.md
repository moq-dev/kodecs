# [S] Run the VA-API tests every night

## Goal

`just vaapi` runs on real Intel and AMD GPUs against `main` every night, and on
demand from the Actions tab. Pull requests never reach the GPU runner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): see
[the NVIDIA quest](/quest/m1/nightly-nvidia.md), which this copies as
`.github/workflows/vaapi.yml` on the runner class the dotfiles issue adds.

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Keep `vaapi.yml` manual-only until the runner is provisioned and a dispatch passes on `main`.

Once a manual dispatch passes on both Intel and AMD render nodes, add a nightly `schedule` to `.github/workflows/vaapi.yml` and add its `name:` to both `.github/workflows/report.yml` and `.github/workflows/alert.yml`, which `just lint` enforces.

## Waiting

- kixel-ai/dotfiles: [add a VA-API runner class](https://github.com/kixel-ai/dotfiles/issues/1322). Clear when the issue is closed, `vainfo` works on both render nodes from the runner's user, and a manual `workflow_dispatch` on `main` succeeds.
