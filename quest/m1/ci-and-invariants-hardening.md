# [XS] Extend queue-build.yml canary to public-linux-arm64

## Goal

Extend `.github/workflows/queue-build.yml`'s `canary` job to support
`public-linux-arm64` / `azure-arm` so the actual merge-queue runners can be
canaried.

The rest of the original quest (closing the ARM64 merge-queue x86-64
`--cfg mir2rs_test_sets` compile/SIMD blind spot, upgrading Android
`kodecs-mediacodec` cross-checking to `cargo clippy -- -D warnings`, and
hardening `just/invariants.py`) landed separately because workflow edits
require maintainer approval.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Extend `.github/workflows/queue-build.yml`'s `canary` job to
  `public-linux-arm64` / `azure-arm`** so the merge-queue runners can be
  canaried directly.

1. In `.github/workflows/queue-build.yml:16-39`, add `public-linux-arm64` /
   `azure-arm` support to `canary` (updating `inputs.host.options`, the job
   `if:` condition, `runs-on`, and the expected runner name check as needed for
   the `public-linux-arm64` runner registration).
2. Run `nix develop --command just lint` to validate workflow checks.

## Hosts

- linux - run `just lint` to validate workflow checks.
