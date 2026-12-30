# [M] Make kodecs-mpegts mux_rate::Meter start-phase invariant

## Goal

Make `kodecs-mpegts`'s `mux_rate::Meter` produce a start-phase-invariant
`Constant`/`Variable` verdict across mid-stream join positions inside its
`no_more` Rattle core so downstream `moq-mux` can delete its duplicate `Meter`
workaround.

Non-goals: adding a `Demux` start-at-PMT knob as a substitute for a
phase-invariant estimator; editing `moq-dev/moq` in this repository (downstream
cleanup follows once `kodecs-mpegts` ships); weakening VBR rejection (all-intra
VBR must still report `Verdict::Variable`).

## Plan

Decided 2026-12-30 (`/quest-import` triage of `#890`):

- ✅ Reproduce start-phase sensitivity on real `kyrion_dirtystart.ts` PCR
  traces directly against `kodecs_mpegts::mux_rate::Meter`, then redesign
  `Meter` inside `no_more` `kodecs-mpegts/src/mux_rate.rt` once
  [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md) ports it to
  Rattle (rejected: adding a `Demux` start-at-PMT knob, which only picks
  another arbitrary phase; majority vote across multiple meters, which biases
  shorter captures and multiplies state; closing `#890` as fixture noise, which
  leaves a live catalog correctness bug and `moq-mux`'s duplicate `Meter`
  workaround from `moq-dev/moq#14686`).

1. **Reproduce and diagnose on the real `kyrion_dirtystart.ts` PCR trace**:
   - `kodecs-mpegts/src/fuzz/captures/kyrion_dirtystart.ts` is truncated to
     ~144 opening packets plus later table/cue packets
     (`kodecs-mpegts/src/fuzz/captures/README.md:1-15`), which is too short to
     fill a 2 s `WINDOW` (`kodecs-mpegts/src/mux_rate.rs:23-35`).
   - First extract the real `(pcr, packet_count)` sequence from `moq-dev/moq`'s
     full `rs/moq-mux/src/container/ts/test_data/scte35/kyrion_dirtystart.ts`
     capture and run it directly through `kodecs_mpegts::mux_rate::Meter` (not
     a Python model) from every starting PCR index with at least `WINDOW` of
     remaining span.
   - Separate the root causes behind the current tumbling `SAMPLE` (0.5 s) /
     `WINDOW` (2 s) instability (`kodecs-mpegts/src/mux_rate.rs:23-35,146-212`,
     `kodecs-mpegts/src/mux_rate.rt:1-39`, moving into `no_more`
     `kodecs-mpegts/src/mux_rate.rt` in PR `#888`; fed via
     `kodecs-mpegts/src/demux/programs.rs:86-111` and
     `kodecs-mpegts/src/clock.rs:150-167,212-260`): distinguish
     sample-boundary glitch splitting (`bursts > 1` / `dips > 1`), 2 s window
     alignment near the 20/1000 tolerance edge, and pre-PMT dirty-start
     transients vs steady-state behavior.
   - Distill the extracted `(pcr, packets)` sequence into a small, self-contained
     test fixture inside `kodecs-mpegts` (kilobytes, keeping `just test` fast)
     that reproduces the start-phase flip before the redesign.
2. **Redesign `Meter` inside `no_more` `kodecs-mpegts/src/mux_rate.rt`**:
   - Keep the redesigned estimator fixed-size, `#![total]`, `#![never_panics]`,
     and `no_more`-certified inside `kodecs-mpegts/src/mux_rate.rt` (never
     weakening `kodecs-mpegts/specs/Allows.antt`).
   - Replace start-anchored tumbling 0.5 s / 2 s buckets with a
     phase-invariant, fixed-horizon estimator (such as fine-grained overlapping
     sliding ring buckets or continuous sliding-horizon interval statistics
     with a minimum sample horizon) so shifting the join PCR cannot split a
     single transient across tumbling boundaries or flip a CBR stream's verdict.
   - Keep the existing public `Meter` / `Verdict` / `WAIT` / `ProgramClock`
     contract intact unless empirical data on the full capture proves a public
     contract change is unavoidable—in which case escalate before breaking it.
   - Preserve every behavioral invariant in `kodecs-mpegts/src/mux_rate/test.rs:1-235`:
     - `all_intra_vbr_does_not_lock_to_the_average` (`:184-203`),
     - `a_lost_datagram_keeps_a_constant_rate` (`:207-235`),
     - `upward_noise_republishes_only_at_a_new_high` (`:68-75`),
     - single-glitch hold, rate-change replacement, instability clear/republish,
       clock-break persistence, and 33-bit PCR wrap.
3. **Add start-phase-invariance and boundary tests**:
   - Define the phase-invariance property explicitly so it composes cleanly
     with the history-dependent verdict hold (`kodecs-mpegts/src/mux_rate.rs:206-209`,
     pinned by `kodecs-mpegts/src/mux_rate/test.rs:225-228`): start-phase
     invariance compares fresh meters (with no earlier verdict) at the same end
     PCR after at least one full measurement horizon (`>= WINDOW`), exempting
     the hold path where an already-published `Constant` rate is retained
     through an isolated transient.
   - Add differential/property tests feeding the real `kyrion_dirtystart` PCR
     trace and synthetic traces (steady CBR, CBR with a single glitch or lost
     datagram, CBR near tolerance edges, PCR wrap, discontinuity, short/partial
     captures, and all-intra VBR) from every starting PCR index with sufficient
     horizon to the same end PCR, asserting start-phase-invariant
     `Constant`/`Variable` verdicts for fresh meters.
   - Extend `kodecs-mpegts`'s `klaw` model (introduced by
     [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md)) if it
     models `Meter` transitions.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-mpegts/mir/`
     records.
   - Run `nix develop --command just ci`,
     `nix develop --command just rattle-package`, and
     `just bench main -- -p kodecs-mpegts` on Linux.
   - Optionally check downstream `moq-dev/moq` import tests locally with a
     temporary `[patch.crates-io]` override (never landed) to confirm
     `Demux`'s own `Meter` matches the expected constant verdict on
     `kyrion_dirtystart.ts` so `moq-mux` can later drop its duplicate `Meter`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just bench`.

## Required

- [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md) - ports `Meter` into `no_more` `kodecs-mpegts/src/mux_rate.rt` so the estimator is redesigned once in Rattle

## Closes

- [#890](https://github.com/moq-dev/kodecs/issues/890)

## Related

- [moq-dev/moq#14686](https://github.com/moq-dev/moq/pull/14686) - downstream `moq-mux` workaround keeping a second `Meter` started at the first PMT
