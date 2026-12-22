# [S] Run the NVIDIA tests every night

## Goal

`just nvidia` runs on a real GPU against `main` every night, and on demand from
the Actions tab. Pull requests never reach the GPU runner.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Schedule both the NVIDIA and VA-API tests (rejected: NVIDIA only; leaving
  both to whoever remembers).

Add `.github/workflows/nvidia.yml` with a schedule and `workflow_dispatch`, on
`[self-hosted, public-nvidia, nixos]`, guarded to `refs/heads/main` of this
repository. Keep `contents: read` and no secrets. The filename must be exactly
that, since the runner's allowlist names it. Follow moq-dev/moq's NVIDIA workflow
for the shell and cache setup.

Check that the job fails when the driver is missing rather than passing with
nothing run, and add it to the watch list in
[scheduled failure issues](/quest/m0/scheduled-failure-issues.md) if that has landed.

## Waiting

- kixel-ai/dotfiles: [allow this repository's `nvidia.yml` on the NVIDIA runner](https://github.com/kixel-ai/dotfiles/issues/1321). Clear when the issue is closed and the runner hosts have deployed it.

## Related

- [Nightly VA-API tests](/quest/m1/nightly-vaapi.md)
