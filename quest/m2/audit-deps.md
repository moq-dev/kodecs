# [M] Audit dependencies

## Goal

Audit Cargo dependencies, Rust pins, and vendored upstream drift, plan follow-up upgrades, and update the baseline for the next run.

## Plan

Baseline from the [2026-12-20 audit](https://github.com/moq-dev/kodecs/pull/396)
of [main](https://github.com/moq-dev/kodecs/commit/27410bbf213e5e8dac4d4484f3ee2411792581e2).

- Compare direct registry dependencies in `cargo metadata --locked` with
  crates.io, including renamed crates and releases outside manifest ranges.
  Four of 43 trailed stable releases. A workspace `cargo update --dry-run`
  covered `cc` 1.14.0 → 1.15.0, `libc` 0.2.191 → 0.2.192 and `zip` 9.9.0 →
  9.10.0. Trial `klaw` 0.5.0 → 0.6.0 separately by updating all three
  dev-dependencies and running the RTMP, SRT and VA-API model checks.
- Resolve each `*/fuzz/Cargo.toml` separately on the nightly pinned in
  `flake.nix` (2026-11-22). All eight used `libfuzzer-sys` 0.4.13. Check
  checksums and yanks across the workspace, proof and fuzz locks. All 190
  distinct registry versions passed.
- Match `kodecs-h264/verify/Cargo.lock` to the Verus Linux binaries in
  `nix/verus.nix`. Both still target December 6. Test the
  [December 13 release](https://github.com/verus-lang/verus/releases/tag/release%2F0.2026.12.13.c2ee748)
  with `vstd` 0.0.0-2026-12-13-1030 and Rust 1.100.1 before moving both
  pins together. The December 20 `vstd` preceded matching binaries.
- Compare the [Rust build pin](/quest/m2/rust-toolchain.md) with
  [MoQ's](https://github.com/moq-dev/moq/blob/1d829b0c98cf7caaad05355f006fa03daab9ae35/rust-toolchain.toml)
  for shared mbx artifacts (both 1.98.1). Fresh default-feature consumers
  of nine published crates and eleven publishable libraries by path each
  passed `cargo check` on Rust 1.91.0 on x86_64 Linux.
- Check workflow SHAs against release tags and Windows tool versions against
  Nix. All nine external pins matched their tags. Weekly Dependabot covers
  newer releases of `create-github-app-token`, `install-nix-action`,
  `mr-boxington-action`, Quest's `setup-mbx` and `install-action`. Compare
  both Nightly and queue builds, which pin different `mr-boxington-action`
  versions (1.7.5 and 1.10.0).

Leave libopus, the NVIDIA Video Codec SDK and all forked upstreams to
[upstream-sync](/quest/m2/upstream-sync.md).

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Scheduled

- 2027-01-20 - one month after the previous run
