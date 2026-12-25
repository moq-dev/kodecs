# [M] Run the VA-API tests every night

## Goal

`just vaapi` runs on real Intel and AMD GPUs against `main` every night, and on
demand from the Actions tab. Pull requests never reach the GPU runner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): see
[the NVIDIA quest](/quest/m1/nightly-nvidia.md), which this copies as
`.github/workflows/vaapi.yml` on the runner class the dotfiles issue adds.

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Land the `workflow_dispatch`-only `.github/workflows/vaapi.yml` first in [gpu-nightly-workflows](/quest/m0/gpu-nightly-workflows.md) to break the GitHub runner-group deadlock, leaving this quest to turn on the nightly `schedule:` and add `vaapi.yml` to `.github/workflows/report.yml` once `dotfiles#1322` brings the `public-vaapi` runner online and a manual dispatch passes on both Intel and AMD render nodes.

## Required

- [Land manual-only GPU workflows](/quest/m0/gpu-nightly-workflows.md) - lands `.github/workflows/vaapi.yml` on `main` so `dotfiles#1322` can provision the runner group

## Waiting

- kixel-ai/dotfiles: [add a VA-API runner class](https://github.com/kixel-ai/dotfiles/issues/1322). Clear when the issue is closed, `vainfo` works on both render nodes from the runner's user, and a manual `workflow_dispatch` on `main` succeeds.
