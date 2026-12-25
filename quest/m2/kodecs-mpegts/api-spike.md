# [M] Spike: Make kodecs-mpegts's Schedule, Unit, Slot, and write APIs value-oriented

## Goal

Implement as a breaking spike and evaluate while and after implementing whether moving `Schedule::complete` onto `Unit<T>`, encoding `Unit`'s placement invariant in a `Placement` enum, consuming `Slot::into_packets(self)`, and replacing unnamed booleans in `write.rs` with typed enums removes ordering/state misuse in `kodecs-mpegts` before `moq-mux` first depends on it.

Build the full breaking change in a draft PR (no compatibility shims), verify with `just ci` and the `proptest` / fuzz models, report the real before/after diff (net LOC delta, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: Annex-B scanner consolidation or module layout (owned by [consolidate](/quest/m2/kodecs-mpegts/consolidate.md) / [#219](https://github.com/moq-dev/kodecs/issues/219)), removing audio PES re-packing (`Pack`), or changing TS wire output.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike while zero crates depend on `kodecs-mpegts` (`moq-dev/moq`'s [kodecs-mpegts](https://github.com/moq-dev/moq/blob/main/quest/0.24/kodecs-mpegts.md) is still waiting), evaluating the implemented shape before merging or dropping (rejected: dropping; keeping compatibility shims).
- ✅ Move `Schedule::complete(item)` onto `Unit<T>` and **keep `Schedule::lead(tables)`** on `Schedule`, because real call sites (`moq-mux/src/container/ts/export.rs:4766`) call `lead` out-of-band on catalog revisions before any media unit exists and rely on `Schedule::lead` merging `waiting.added` across revisions and refused pushes (rejected: moving both `complete` and `lead` onto `Unit<T>`/`push`).

Changes to build and evaluate:

1. **Move completions onto `Unit<T = ()>`** (`kodecs-mpegts/src/schedule.rs:489-555,1654-1660,1781`):
   - Remove ambient `Schedule::complete(&mut self, item: T)` and `self.completions` staging state.
   - Parameterize `Unit<T = ()>` with its completion items (`with_completion(item)` / `with_completions(items)`). Note: `Schedule::push` already takes `self.completions` before checking errors (`schedule.rs:1781`), so refused pushes already drop their data; the bug class eliminated here is specifically a caller calling `complete(item)` and then returning early or skipping `push`, which currently leaves stale items attached to the next unrelated unit. Evaluate during the spike whether removing that ambient-staging coupling earns its breaking change alongside items 2–4.
2. **Encode placement invariant in `Placement`** (`kodecs-mpegts/src/schedule.rs:489-555`):
   - Replace `Unit::new` + `Unit::placed` + runtime-checked `Unit::with_prefix` (which fails in `Schedule::push` if called on a non-placed unit) with a single `Placement` enum (`Placement::Deadline(Timing)` vs `Placement::At { at: Duration, decode: Duration, prefix: usize }`).
3. **Consume `Slot` when laying out packets** (`kodecs-mpegts/src/schedule.rs:1150-1240`):
   - Replace `Slot::layout(&mut self, clock, null)` (which drains `self.completions` via `std::mem::take` and leaves a half-emptied `Slot` that returns empty completions if called twice) with consuming `Slot::into_packets(self, clock, null)` (or returning `(Vec<u8>, Completions<T>)` by value after callers read metadata fields, or returning a struct with the metadata if needed).
4. **Replace unnamed booleans in `write.rs`** (`kodecs-mpegts/src/write.rs:44-135`):
   - Replace `flag: bool` on `pes_packets`, `whole_pes_packets`, and `section_packets` with a typed enum (e.g., `Discontinuity` / `Continuity::Normal | Discontinuity`) and replace `PesUnit::is_video: bool` with a typed `PesKind::{BoundedAudio, UnboundedVideo}` (or `Length::{Bounded, Unbounded}`) enum.
5. **Verify & evaluate**:
   - Update unit tests, `proptest` state-machine models, and fuzz drivers (`src/fuzz/schedule.rs`) and run `nix develop --command just ci`.
   - Report in the draft PR: net LOC delta, before/after call-site diffs (checking `moq-mux/src/container/ts/export.rs` mentally or against an untracked sketch for caller ergonomics), bug classes eliminated, and any friction (e.g., whether callers need `Slot` metadata after `into_packets`), then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Related

- [Consolidate kodecs-mpegts Annex-B and modules](/quest/m2/kodecs-mpegts/consolidate.md) - runs after this spike so modules move once and `prune-tests` does not rewrite tests twice
