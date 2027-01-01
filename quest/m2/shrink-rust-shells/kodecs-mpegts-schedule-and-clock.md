# [M] Port kodecs-mpegts PCR-grid scheduler, release clock, and stream stepping into Rattle

## Goal

Move `kodecs-mpegts`'s PCR-grid packet scheduler, release clock, and stream
stepping (`schedule.rs` 1,276 LOC, `release_clock.rs` 471 LOC, `step.rs` 428
LOC) into `kodecs-mpegts`'s proven native Rattle core as a single cohesive
pipeline — revisiting the `2027-01-01` partial revert of `#989` by using a
zero-alloc fixed bitset for PID sets, eliminating per-packet Rust↔Rattle FFI
hops, preserving multi-packet OOM rollback atomicity, and matching or beating
pre-`#989` `release`/`demux`/`follow` benchmark speeds.

Non-goals: re-introducing `#989`'s 1 KiB `Vec<u64>` heap allocation per PID
set, `handle_alloc_error` aborts, or trivial `λ _. ⊤` proofs; breaking
`kodecs-mpegts` public semver.

## Plan

1. **Port `schedule.rs`, `release_clock.rs`, and `step.rs` cleanly into `.rt`**:
   - Represent PID sets (`Pids`) in Rattle as a fixed inline `[u64; 128]`
     bitset (or compact bounded set) with zero heap allocation on the hot path,
     avoiding `#989`'s heap churn.
   - Port `release_clock::Clock` (including `Intake`/`Cut` arithmetic and
     multi-packet OOM rollback atomicity tested in `tests/out_of_memory.rs`),
     `step.rs` program-matching state machine, and `schedule.rs` PCR-grid
     packet scheduling into `.rt` so `Clock::push` and `Schedule::step` run
     end-to-end inside Rattle with no per-packet Rust↔Rattle FFI calls.
   - Certify under `kodecs-mpegts/specs/Allows.antt` (`fallible_allocations` /
     `no_more` for non-allocating helpers) with zero `handle_alloc_error`
     aborts.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-mpegts/mir/` records.
   - Record before/after `just bench origin/main` timings (`release`, `demux`,
     `follow`, `import`) in PR `## Validation`, confirming parity with or
     improvement over the post-[mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md)
     baseline (fail the PR if `release` or `demux` regresses >2%).
   - Run `nix develop --command just ci`, `just miri kodecs-mpegts`,
     `just semver kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just miri kodecs-mpegts`, `just semver kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Required

- [mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md) - restores OOM atomicity and establishes the pre-`#989` speed baseline in `release_clock.rs` and `step.rs`
- [kodecs-mpegts-demux-and-health](/quest/m2/shrink-rust-shells/kodecs-mpegts-demux-and-health.md) - moves PAT/PMT/clock primitives into `.rt` so `release_clock` and `schedule` stay inside `.rt` with zero FFI hops

## Related

- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter
