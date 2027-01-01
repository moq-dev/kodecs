# [M] Partially revert kodecs-mpegts #989, fix OOM atomicity, and recover read speed

## Goal

Revert the negative-ROI portions of `#989` (`3c4c28fa`) in `kodecs-mpegts`
(`step.rt`, `psi.rt::program_map`, `release_clock.rt::{Intake,Cut}`, and the
old-Rust stream-matching reference that only tests `step.rt`), keep the genuinely valuable
protocol modules (`write.rt` and `sections.rt`) in Rattle, eliminate the
re-introduced `error::allocated()` (`handle_alloc_error`) aborts, fix
multi-packet `release_clock::Clock::push` OOM rollback atomicity, and recover `#989`'s `+6%..+13%` `release`/`demux`/`follow`
performance regressions.

Non-goals: reverting `write.rt` or `sections.rt`; reverting `#971` (SCTE-35
component splices, invalid PMT PID refusal, AVC staging) or `#986` (`Demux::next`
OOM reporting and `no_more` lock); weakening `kodecs-mpegts/specs/Allows.antt`.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Partially revert `#989` (`3c4c28fa`) and clean up OOM atomicity & speed**
  rather than keeping `+1,137` `.rt` lines, 10 re-introduced `handle_alloc_error`
  aborts, 6 trivial `λ _. ⊤` proofs, 608 lines of duplicated old Rust in
  `src/model/reference.rs`, and `+6%..+13%` `release`/`demux` slowdowns
  (rejected: full revert of `#989`; fixing forward with `step.rt`/`psi.rt::program_map`/
  `release_clock.rt::{Intake,Cut}` still in Rattle).

1. **Partially revert `#989`'s low-leverage/regressive Rattle ports**:
   - Restore Rust implementations of `Pmt::read` (`psi.rs`), `step.rs` (eliminating
     `step.rt::Pids`'s 1 KiB `Vec<u64>` heap allocation per set), and
     `release_clock.rs`'s `Intake`/`Cut` arithmetic while keeping `#971`'s and
     `#986`'s correctness and OOM fixes intact.
   - Delete `step.rt`, `psi.rt::program_map`, `release_clock.rt::{Intake,Cut}`,
     and their ~60 unnecessary `snek.toml` exports / `Allows.antt` entries.
   - In `kodecs-mpegts/src/model/reference.rs`, delete only the stream-matching
     reference and `streams_match_as_in_the_reference`, which cover `step.rt`.
     Keep the writer, splice, timestamp, and section references and their four
     proptests: they are the only differential oracle for the generated Rust of
     `write.rt` and `sections.rt`, as `AGENTS.md` requires.
   - Keep `write.rt` and `sections.rt` in Rattle (and preserve `("", no_more)` at
     the crate root of `kodecs-mpegts/specs/Allows.antt`).
2. **Eliminate `error::allocated()` (`handle_alloc_error`) aborts**:
   - Remove `kodecs-mpegts/src/error.rs:181` (`error::allocated()`) and every call
     site (`packet.rs`, `psi.rs`, `step.rs`) so core OOM is reported as
     `Error::OutOfMemory` instead of aborting (fulfilling `#986`'s contract).
     Mark the PR `!` if any public method signature must change to return
     `Result` (cleanly scoped to `kodecs-mpegts` alone, never bundled with
     unrelated crates).
3. **Fix multi-packet OOM rollback atomicity**:
   - In `kodecs-mpegts/src/release_clock.rs:193-211` (`Clock::push`), ensure an
     OOM on packet `k > 0` of a multi-packet `Input` does not leave packets
     `0..k` mutated in `self.continuity`, `self.pat`, or `self.pmt` (either
     stage/validate before committing or roll back completely so retrying the
     same `Input` succeeds identically).
   - Leave `sections.rt`'s `reassemble` clearing `held` on `lost` before `read()`
     can fail. After a refused read `release_clock` forgets the packet's counter,
     so the retry counts as contiguous, and a kept partial section would be
     joined to bytes from after the gap.
   - Add multi-packet OOM retry regression tests in
     `kodecs-mpegts/tests/out_of_memory.rs` covering packet `k > 0` failure,
     and that a retry after a gap and OOM never joins bytes across the gap.
4. **Verify speed recovery & checks**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-mpegts/mir/`
     records.
   - Record before/after `just bench origin/main` numbers for `kodecs-mpegts`
     (`release`, `demux`, `follow`, `import`) in PR `## Validation`, verifying
     recovery back to pre-`#989` (`30610b0a`) speed.
   - Run `nix develop --command just ci`, `just semver kodecs-mpegts`,
     `just miri kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just miri kodecs-mpegts`, `just semver kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md) - updated shell-shrink criteria after `#989`
- [rtmp-partial-revert-987](/quest/m1/rtmp-partial-revert-987.md) - sibling partial revert for `#987`
