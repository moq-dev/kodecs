# [M] Publish kodecs's dev shells to nix.kixel.quest

## Goal

Every host, the merge queue, and developers substitute kodecs's Linux dev
shells (`default`, `reference-build`, `verus`) from https://nix.kixel.quest
instead of rebuilding them. Today no cache holds the `.#verus` closure (Rust 1.100.1 with
`rustc-dev`, plus `nix/verus.nix`'s Verus) or the rust-overlay toolchain join,
so 32 of 54 queue runs from 2026-12-04 to 2026-12-07 rebuilt 13-15 derivations
(27-42 s on desktop/fedora, 120-141 s on nixos), and
[run 47763404626](https://github.com/moq-dev/kodecs/actions/runs/47763404626)
ran out of disk building Verus.

## Plan

Decided 2026-12-20 (maintainer, /quest-run): ✅ Publish dev shells to https://nix.kixel.quest via quest cache push (GitHub OIDC id-token: write, [repo] cache in quest.toml, zero static secrets) (rejected: legacy nix.moq.dev with static cache-write NIX_SIGNING_KEY / NIX_B2_CI_* secrets).

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Promote to `m0` because uncached Verus closures caused real out-of-disk merge-queue failures and 2 to 4 minute rebuilds on 32 of 54 runs (rejected: keeping in `m1`).

Settled (2026-12-07, `/quest-import` of
[#212](https://github.com/moq-dev/kodecs/issues/212)):

- ✅ A hosted `.github/workflows/nix-cache.yml` workflow on push to `main` runs `quest cache push` with `permissions: id-token: write`, publishing the `[repo] cache` outputs to https://nix.kixel.quest. No static secrets or environment setup are required.

Verify with the workflow succeeding and `curl <cache>/<hash>.narinfo` returning 200 for the join, Verus, and the 1.100.1 components after a push, followed by a queue run that builds no derivation.

## Waiting

- Maintainer (action): after this PR lands, confirm the `nix-cache` workflow succeeds on both Linux runners, verify the published join, Verus, and Rust 1.100.1 narinfos return HTTP 200 from `https://nix.kixel.quest`, then run the merge queue and confirm it builds no derivation.

## Closes

- [#212](https://github.com/moq-dev/kodecs/issues/212)
