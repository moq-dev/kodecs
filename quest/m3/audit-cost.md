# [L] Audit build and CI cost

## Goal

Run the `cost` audit: `quest audit cost` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Baselines from the second run (2026-12-07, tree `afba871`, from recorded Actions history; nothing was rerun on the shared hosts). Compare like with like:

- Merge queue (`Merge queue / CI` on the self-hosted `public` runners): 151 jobs from 2026-11-30 to 2026-12-07, 7.8 runner-hours. The `just ci` step in successful groups from 2026-12-04 took a median of 72 s on desktop, 88 s on fedora, and 277-283 s on the two nixos slots, with a maximum of 1319 s. The first run's 7-23 s predates the conformance harness, the opus harness, Verus, and kodecs-h264-reference's compile check.
- A warm desktop group (`afba871`, 67 s): 8 s to the dev shell, about 12 s of `just check`, 45 s of `just test`, and 1-5 s of `just verify` with unchanged proofs. Tests run single-threaded across binaries: kodecs-opus-harness's six one-test binaries take 31 s and kodecs-h264-harness's conformance binary 8 s, one after another.
- Nix: 32 of the 54 queue runs from 2026-12-04 built 13-15 derivations, 21 of 26 on nixos. These were the rust-overlay toolchain join (26-32 s with the default profile's rust-docs) and the `.#verus` shell's Rust 1.100.0 (`rustc-dev` included), fetched from static.rust-lang.org, plus `nix/verus.nix`. A cold Verus phase took 120-141 s on nixos and 27-42 s on desktop and fedora. On 2026-12-07 neither cache.nixos.org, nix.kixel.quest, nor nix.moq.dev held the join or any 1.100.0 path. nix.kixel.quest and nix.moq.dev did hold the 1.98.1 components.
- This run set `profile = "minimal"` in `rust-toolchain.toml`. That drops rust-docs (740 MB of the 1.38 GB x86_64 Linux toolchain, and 67,000 files on aarch64-darwin) and cargo's libsecret. The join's rebuild went from 21.3 s to 0.8 s (aarch64-darwin, `nix build --rebuild`).
- Conformance inputs: each runner's first group fetched all 99-101 archives in 250-510 s. The cache then persisted, except that nixos's first slot refetched them once on 2026-12-07.
- Queue failures (20): 14 from runners whose mbx config left `gc.auto` on (2026-12-03), 2 `No space left on device` on nixos (2026-12-07, [kixel-ai/dotfiles#706](https://github.com/kixel-ai/dotfiles/issues/706)), 3 cancelled (2026-11-30), and 2 caused by the PRs themselves (a stale lockfile and a lint).
- Scheduled and release jobs, which the `ci` audit owns, recorded for scale: the Nightly's Kani job takes 99-111 min hosted, Rust benchmarks 20 min (cancelled at 61 min on 2026-12-06), Reference decoders 5-7 min, Windows 7 min, and V4L2 1.5 min. Fuzz is ten 6.5-8 min jobs. Release's `Plz` averages 90 s over 100 pushes.
- Published `.crate` sizes at 0.1.0 (first run): kodecs-opus 249 KiB, kodecs-nvenc 162 KiB, kodecs-rtmp 88 KiB, kodecs-h264 55 KiB, kodecs-v4l 53 KiB.

Check first:

- Recorded history beats reruns. List runs with `gh api "repos/moq-dev/kodecs/actions/workflows/queue.yml/runs?created=>=<date>"`, fetch each job's log with `gh api --allow-escape-sequences repos/moq-dev/kodecs/actions/jobs/<id>/logs`, and split the `just ci` step by its markers: `quest: N documents ok` is the shell ready, `fetching ` an input download, `building '` a Nix build, and the last `Doc-tests` the start of `just verify`.
- Count the queue runs that still build Nix derivations, after https://github.com/moq-dev/kodecs/issues/212 (cache the `.#verus` closure and the toolchain join) and [kixel-ai/dotfiles#706](https://github.com/kixel-ai/dotfiles/issues/706) (nixos's public store out of space).
- Check whether https://github.com/moq-dev/kodecs/issues/213 (run the test binaries concurrently) landed, and compare `just test` on desktop against its 45 s.
- Check whether moving to Rust 1.100 (`/quest/m1/rust-toolchain.md`) let the `.#verus` shell share the default toolchain's components, leaving only `rustc-dev` and Verus.

No `Required` on m2: m2 also holds kodecs-h264's decoder work, which would hold this audit for months; `Scheduled` paces it instead.

Rejected:

- Installing cargo-fuzz from nixpkgs rather than `cargo install` in fuzz.yml. moq-dev/moq's identical step takes 20-25 s per job, and `just fuzz` would still need rustup's nightly.
- An mbx or Actions cache in release.yml. It would save at most the 45 s substitution on a job nothing waits on, and restoring a cache into the job holding the publish credentials invites cache poisoning.
- A slimmer release shell without the C toolchain: rustc links through `cc`.
- Excluding kodecs-nvenc's vendored headers from its package: they hold the package's only copy of NVIDIA's license notice, which covers the bindings generated from them.

## Audit

- cost

## Scheduled

- 2026-12-14 - one week after the last run
