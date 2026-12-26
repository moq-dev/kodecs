# [L] Audit build and CI cost

## Goal

Audit build, test, and CI cost across the repository, propose concrete reductions or plan follow-up quests for regressions, and update the baseline for the next run.

## Plan

The [December 21 audit](https://github.com/moq-dev/kodecs/pull/428) covers runs
created after December 14 at 08:15 UTC through December 21 at 08:15 UTC, 2026,
ending at [eda648b7](https://github.com/moq-dev/kodecs/commit/eda648b741f11e3e941d83e4d59706b9f1c882b0).
Sum job durations, including failed and cancelled jobs, separately for GitHub
and Azure. Compare scheduled runs separately from manual dispatches.

- **Nightly.** The seven schedules ran December 15–20 (two on December 16), all
  after [the move to Azure](https://github.com/moq-dev/kodecs/pull/334). All seven Rust
  benchmark jobs were cancelled around the 60-minute limit. They used 7.05 of
  10.25 GitHub runner-hours. All seven reference jobs passed on Azure
  (1.14 hours, median 545 s). The [first
  scheduled run after the shell changes](https://github.com/moq-dev/kodecs/actions/runs/50628842081)
  took 436 s for reference decoders. Across the week, mbx reported 927 hits
  and 133 misses for reference decoders, 2,595 hits and 158 misses for
  benchmarks, and two remote failures on the benchmark job in run 29.
- **Fuzz.** Seven schedules ran 19 jobs each. The 16 GitHub jobs averaged
  122.1 min per schedule across the first six and used 105.8 min on
  [December 20](https://github.com/moq-dev/kodecs/actions/runs/50629301959).
  The three Azure jobs used 3.55 hours in total. Six early failures in
  `opus_encode` distort that total. Compare successful runs separately.
- **Release.** All 41 Plz jobs passed. The nine before [the release shell
  change](https://github.com/moq-dev/kodecs/pull/339) averaged 144.2 s and
  built cargo-swole. From [run 246](https://github.com/moq-dev/kodecs/actions/runs/49349239000)
  the 32 jobs averaged 63.3 s (median 62.5 s, range 42–93 s) and none built
  cargo-swole. One cancelled workflow started no job.
- **Queue.** All 42 CI jobs passed on Azure x64 in 1.34 runner-hours.
  The [switch from merge groups to pushes](https://github.com/moq-dev/kodecs/pull/349)
  changed the population. The median `just test` was 91.9 s over 34 executions.
  The other eight reused the test result and had a median check step of 8.5 s.
- **Verification.** From queue run 267, 14 of 33 jobs reused Quest's verify
  result. Seven verified dependencies and project proofs (median 89.8 s),
  seven reported project proofs alone (14.4 s), and five printed no new
  proof results (32.5 s). For those five, Cargo itself took a median 0.05 s.
  In [run 298](https://github.com/moq-dev/kodecs/actions/runs/50654635643),
  nix.kixel.quest supplied Verus, Rust 1.100.1 and cargo-swole. The workspace
  still pins Rust 1.98.1. Local store reuse is silent.

Check first:

- Query the runs and jobs APIs for `queue.yml`, `release.yml`, `nightly.yml`,
  `fuzz.yml` and `nix-cache.yml` from the cutoff above. For [the benchmark
  work](https://github.com/moq-dev/kodecs/pull/177), compare elapsed time,
  total runner time and coverage of the discovered suite on the same revision.
- Compare Nix substitution and mbx object reuse separately in Nightly. Since
  [#421](https://github.com/moq-dev/kodecs/pull/421), Miri and Sanitizers both
  substitute the nightly toolchain, and Sanitizers' [second scheduled
  run](https://github.com/moq-dev/kodecs/actions/runs/51087196735) hit 55 of 55
  mbx lookups. Miri runs without mbx, as `cargo miri` ignores `RUSTC_WRAPPER`.
- Separate shell setup from direct Verus time in `just verify` and release-plz time
  in Plz before changing either cache. The release mean still exceeds the
  previous 25–35 s estimate. Recheck Rust pin alignment with MoQ's
  `rust-toolchain.toml`.
- With conformance vectors [staged](https://github.com/moq-dev/kodecs/pull/337),
  compare warm `just test` with and without debug info on the same runner and
  revision, keeping compiler cache state and sandbox replay counts comparable.

Rejected:

- An mbx or Actions cache in release.yml. It would save at most the 45 s substitution on a job nothing waits on, and restoring a cache into the job holding the publish credentials invites cache poisoning.
- A release shell without the C toolchain (`mkShellNoCC`): rustc links through `cc`. (`devShells.release` keeps `pkgs.mkShell`'s C toolchain while dropping `swole` and dev-only tools.)
- Excluding kodecs-nvenc's vendored headers from its package: they hold the package's only copy of NVIDIA's license notice, which covers the bindings generated from them.

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Run monthly, set in `## Scheduled` by each run (rejected: weekly). The run due
  on 2026-12-21 schedules the next for 2027-01-21. The
  [crate deep read](/quest/m2/audit-crate.md) runs weekly instead.

## Role

- advice

## Scheduled

- 2027-01-21 - one month after the last run
