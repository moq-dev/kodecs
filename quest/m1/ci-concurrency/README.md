# Cut resource waste and unblock higher agent concurrency

## Goal

Eliminate the highest-impact CPU, RAM, disk, and lock-contention bottlenecks in
`kodecs`'s local gate (`just ci`), Rattle build scripts, and GitHub Actions
workflows so more agents can work and run gates concurrently on shared hosts
without sacrificing any verification coverage or weakening publishing trust
boundaries.

Non-goals: weakening or dropping merge-queue verification checks, letting
crates.io publishing jobs restore from a shared build cache, modifying public
crate APIs or wire formats, or duplicating cross-repository upstream work in
`kixel-ai/snek` or `kixel-ai/swole` (tracked as upstream issues where
applicable).

## Plan

All four child quests are independent and designed to land in parallel with
minimal file overlap:

- [rattle-build-scripts.md](/quest/m1/ci-concurrency/rattle-build-scripts.md)
  (`kodecs-*/build.rs`, `rattle/*/build.rs`) — stop invalidating Rattle
  translations on `PATH` changes or `.rs` shell edits, using recursive `.rt`
  tracking for nested crates like `kodecs-opus`.
- [rattle-gate-and-packaging.md](/quest/m1/ci-concurrency/rattle-gate-and-packaging.md)
  (`quest.toml`, `just/rattle.py`, `just/rattle.just`) — move `rattle-package`
  out of `phase = "fast"`, make packaging checks optimized and properly keyed,
  parallelize `snek fetch`, and avoid staging all 13 Rattle crates on every
  single `emit`.
- [gate-build-dedup-and-concurrency.md](/quest/m1/ci-concurrency/gate-build-dedup-and-concurrency.md)
  (`just/gate.just`, `kodecs-aec-harness/parity.sh`,
  `kodecs-opus-harness/tests/encode_random.rs`) — eliminate 3× Cargo
  compilation and 3× C `libopus` builds per `just ci`, bound `swole test` and
  shard `encode_random.rs`, serialize concurrent `cargo miri setup`, coalesce
  serial `wasm32` checks, and move `parity.sh` out of `clippy`.
- [ci-workflows-cache-and-scoping.md](/quest/m1/ci-concurrency/ci-workflows-cache-and-scoping.md)
  (`flake.nix`, `.github/workflows/release.yml`, `.github/workflows/fuzz.yml`,
  `scripts/bench-size.sh`) — wire `setup-mbx` and the `.#fuzz` `shellHook` into
  `fuzz.yml` (never into crates.io publishing), safely scope `release.yml`
  Rattle checks against the last passing `verify-rattle-package` commit, and
  keep `bench-size.sh --check` from doing throwaway cold release builds.

## Related

- [Stop Cloudflare edge-caching 404s on mir.moq.dev](/quest/m0/mir-404-no-cache.md) - eliminates `Release` workflow retry loops caused by cached 404s
- [rattle-build-scripts.md](/quest/m1/ci-concurrency/rattle-build-scripts.md)
- [rattle-gate-and-packaging.md](/quest/m1/ci-concurrency/rattle-gate-and-packaging.md)
- [gate-build-dedup-and-concurrency.md](/quest/m1/ci-concurrency/gate-build-dedup-and-concurrency.md)
- [ci-workflows-cache-and-scoping.md](/quest/m1/ci-concurrency/ci-workflows-cache-and-scoping.md)
