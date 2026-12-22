# [M] Run the VA-API tests every night

## Goal

`just vaapi` runs on real Intel and AMD GPUs against `main` every night, and on
demand from the Actions tab. Pull requests never reach the GPU runner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): see
[the NVIDIA quest](/quest/m1/nightly-nvidia.md), which this copies as
`.github/workflows/vaapi.yml` on the runner class the dotfiles issue adds.

The host, `desktop`, has an Intel and an AMD render node, and `just vaapi` tests
each in turn. Print each GPU's driver version in the job log, because a driver
update can change which streams pass. Set a timeout so a hung driver cannot hold
the runner.

## Waiting

- kixel-ai/dotfiles: [add a VA-API runner class](https://github.com/kixel-ai/dotfiles/issues/1322). Clear when the issue is closed and `vainfo` works on both render nodes from the runner's user.

## Related

- [VA-API conformance](/quest/m1/kodecs-vaapi-conformance.md) - adds the largest suite this runs
