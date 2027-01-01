# [M] Port kodecs-mpegts demux, PSI, PES, video timing, health, and clock into cohesive Rattle

## Goal

Move the remaining production Rust demuxing and analysis pipeline of
`kodecs-mpegts` (`demux.rs` 410 LOC, `demux/programs.rs` 302 LOC,
`demux/unclaimed.rs` 45 LOC, `packet.rs` 425 LOC, `psi.rs` 424 LOC,
`pes.rs` 334 LOC, `descriptor.rs` 199 LOC, `si.rs` 102 LOC,
`video.rs` 234 LOC, `video/timing.rs` 424 LOC, `health.rs` 522 LOC,
`clock.rs` 324 LOC, `damage.rs` 86 LOC, `mux_rate.rs` 135 LOC, `write.rs` 195
LOC) into `kodecs-mpegts`'s proven native Rattle core as one cohesive pipeline
with zero per-packet Rust↔Rattle FFI hops, zero `handle_alloc_error` aborts,
and strict `just bench` speed parity.

Non-goals: porting `schedule.rs`, `release_clock.rs`, and `step.rs` (owned by
[kodecs-mpegts-schedule-and-clock](/quest/m2/shrink-rust-shells/kodecs-mpegts-schedule-and-clock.md));
porting Rust `fuzz/` or `model/` harnesses (owned by
[rattle-harnesses-and-fuzz](/quest/m3/rattle-harnesses-and-fuzz/README.md));
or breaking `kodecs-mpegts` public semver.

## Plan

1. **Move packet/PSI/PES/video/health/clock logic into cohesive `.rt` modules**:
   - Port `Demux` and `Programs` (`demux.rs`, `demux/programs.rs`,
     `demux/unclaimed.rs`), TS packet header/adaptation handling (`packet.rs`),
     PAT/PMT/SDT/descriptor parsing (`psi.rs`, `descriptor.rs`, `si.rs`),
     PES reassembly (`pes.rs`), H.264/H.265 video framing and DTS/PTS timing
     (`video.rs`, `video/timing.rs`), ETSI TR 101 290 `Health` counters
     (`health.rs`, `damage.rs`), PCR `Clock` recovery (`clock.rs`), `mux_rate.rs`,
     and `write.rs` orchestration into `.rt`.
   - Keep packet ingestion (`Demux::push` / `Demux::next`) as a single Rattle
     entry point per batch rather than hopping Rust↔Rattle per packet or per
     section (avoiding the overhead that `#989` hit).
   - Maintain `("", no_more)` / `fallible_allocations` in
     `kodecs-mpegts/specs/Allows.antt` with zero `handle_alloc_error` aborts
     and full OOM rollback atomicity.
2. **Keep differential oracles and verify performance**:
   - Keep existing `src/model/reference.rs` differential tests passing against
     the expanded `.rt` core until
     [in-crate-tests-models-and-benches](/quest/m3/rattle-harnesses-and-fuzz/in-crate-tests-models-and-benches.md)
     migrates them.
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-mpegts/mir/` records.
   - Record before/after `just bench origin/main` timings (`demux`, `follow`,
     `import`) in PR `## Validation`, confirming no speed regression vs
     post-`#989`-revert baseline.
   - Run `nix develop --command just ci`, `just miri kodecs-mpegts`,
     `just semver kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just miri kodecs-mpegts`, `just semver kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Required

- [mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md) - restores OOM atomicity, removes `handle_alloc_error` aborts, and recovers pre-`#989` speed baseline first
- [h264-library-entry](/quest/m1/h264-library-entry.md) - provides `kodecs-h264/src/lib.rt` needed by `video/timing.rs` (`kodecs_h264::PocTracker` / syntax) in `.rt`

## Related

- [kodecs-mpegts-schedule-and-clock](/quest/m2/shrink-rust-shells/kodecs-mpegts-schedule-and-clock.md) - ports `schedule.rs`, `release_clock.rs`, and `step.rs`
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter
