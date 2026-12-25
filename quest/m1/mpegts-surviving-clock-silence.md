# [S] Preserve multi-clock silence grace for a lone surviving MPEG-TS clock

## Goal

When a PAT or PMT drops the second-to-last program clock in `kodecs-mpegts`, the surviving clock keeps the 200 ms multi-clock silence limit for its in-progress interval until its next PCR arrives (restarting grading under the 100 ms lone-clock limit), so a compliant clock whose PCRs stay within 100 ms never incurs a false `pcr_repetition_error` — non-breaking with zero public API changes.

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` master backlog reconciliation):

- ✅ Fix [moq-dev/kodecs#566](https://github.com/moq-dev/kodecs/issues/566) in `kodecs-mpegts/src/health.rs` by keeping the looser 200 ms silence limit on the surviving clock's in-progress interval until its next PCR restarts grading under the 100 ms lone-clock limit (rejected: leaving deterministic false-positive `pcr_repetition_error` counts on PAT program removals).

Culprit: [moq-dev/kodecs#510](https://github.com/moq-dev/kodecs/pull/510) (follow-up filed by [moq-dev/kodecs#567](https://github.com/moq-dev/kodecs/pull/567), which fixed the `HashMap`-order bug for clocks dropped together).

Root cause: `Intervals::silence` (`kodecs-mpegts/src/health.rs:398-403`) allows `2 * PCR_LIMIT` (200 ms) while several program clocks run (because the shared health clock may stand still between two PCRs of the program it follows) and `PCR_LIMIT` (100 ms) for a lone clock. When `Intervals::drop_clocks` (`health.rs:426-435`) removes the second-to-last clock, `self.pcr.len()` drops to `1` and immediately grades the surviving clock's silence (accumulated under the coarser multi-clock reading) against 100 ms. `Intervals::name_clock` (`health.rs:406-423`) already handles the opposite transition symmetrically.

Implementation:

1. **Keep the looser limit until the survivor's next PCR (`kodecs-mpegts/src/health.rs`)**:
   - Track the silence limit (or a `shared_interval: bool` flag) per `Progress` entry in `Intervals::pcr`: when `Intervals::drop_clocks` reduces `self.pcr.len()` from `>= 2` to `1`, mark the lone surviving clock so its current interval continues grading against `2 * PCR_LIMIT` (200 ms) across `Intervals::pcr` (`:327`), `Intervals::name_clock` (`:408`), `Intervals::drop_clocks` (`:428`), and `Intervals::report` (`:466`), and clear that flag (restoring `PCR_LIMIT`, 100 ms) once its next PCR arrives in `Intervals::pcr` and resets its interval.
   - Preserve `Intervals::drop_clocks`'s order-independent grading for dropped clocks ([moq-dev/kodecs#567](https://github.com/moq-dev/kodecs/pull/567)) and `Intervals::name_clock`'s pre-join lone-clock grading.
2. **Regression tests & verification**:
   - Reproduce the exact `#566` scenario in `kodecs-mpegts/src/demux/programs/test.rs` (extending `clocks_in_time_do_not_fail_each_other` at `:344` or adding a dedicated test on input read at once: Program 1 PCR every 80 ms from 0, Program 2 PCR every 95 ms from 70, PAT drops Program 1 at 161 ms — because `self.clock` follows Program 1, Program 2's 70 ms PCR records `progress.last = self.clock.now() = 0 ms` at `health.rs:375` while Program 1 advances `self.clock` to `160 ms` by 160 ms, producing 160 ms of health-clock silence that fails the lone-clock 100 ms limit once Program 1 drops; assert 0 `pcr_repetition_error`), and add negative coverage asserting a surviving clock that truly goes silent past 200 ms (or past 100 ms after its next lone PCR) still counts `pcr_repetition_error`.
   - Run `nix develop --command just ci`.

## Closes

- [#566](https://github.com/moq-dev/kodecs/issues/566)
