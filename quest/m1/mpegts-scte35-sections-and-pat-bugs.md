# [S] Fix kodecs-mpegts SCTE-35 splice_lead, Sections underflow, PAT, and AVC budget bugs

## Goal

Fix four verified parser/packetizer bugs in `kodecs-mpegts`—broken SCTE-35
`splice_lead` CRC and component-splice parsing (`write.rs`), subtraction
underflow panic in `SectionReassembler::drain` via public `Sections::push`
(`packet.rs`/`pes.rs`), silent acceptance of multi-program PATs and invalid
`pmt_pid` `0`/`0x1FFF` in `release_clock::Clock::tables`, and `usize::MAX` AVC
NAL budget + in-place `avc_ctx` mutation in `video::timing::Clock::avc`—and add
a fuzz target covering `write.rs` and `Sections::push`.

Non-goals: replacing `exhausted()` with `Error::OutOfMemory` (tracked in
[mpegts-oom-error-and-allows-tightening](/quest/m2/rattle-advanced-features/mpegts-oom-error-and-allows-tightening.md))
or moving the Rust protocol shell into Rattle (tracked in
[kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix the four verified parser/packetizer bugs in `m1` before the `m2`
  shell rewrite so the rewrite inherits regression tests and fuzz coverage,
  while keeping `Error::OutOfMemory` conversion in `m2` (rejected: bundling
  OOM error conversion with parser bug fixes).

1. **Fix ANSI/SCTE 35 `splice_lead` (`kodecs-mpegts/src/write.rs:270-297`)**:
   - Verify `psi::crc_ok(section)` (matching `adjust_splice` at line 317) and
     `protocol_version == 0` before returning a splice lead duration.
   - In `splice_insert` with `program_splice_flag == 0` and
     `splice_immediate_flag == 0`, parse each component entry's
     `time_specified_flag` properly per ANSI/SCTE 35 Table 9 (a component with
     `time_specified_flag == 0` occupies 2 bytes: `component_tag` + 1-byte
     `splice_time()`, not 6 bytes) so valid splice times on later components
     are not rejected.
2. **Fix `SectionReassembler::drain` underflow via public `Sections::push` (`kodecs-mpegts/src/packet.rs:384-419`, `kodecs-mpegts/src/pes.rs:321-330`)**:
   - Write a failing unit test calling public `Sections::push` with
     `Some(&clock)` and non-monotonic/small `at` (e.g. `at == 0` across two
     packets where `acc.len() > 188` after draining a section) reproducing the
     `end - self.acc.len() as u64` subtraction underflow panic.
   - Replace unchecked `end - self.acc.len() as u64` with `checked_sub` (or
     validate monotonic `at`) so non-monotonic caller offsets cannot panic.
3. **Fix `release_clock::Clock::tables` PAT validation (`kodecs-mpegts/src/release_clock.rs:437-446`)**:
   - Match `packet::select` semantics: reject ambiguous multi-program PATs
     when `self.program == None` and reject invalid `pmt_pid` values
     (`Pid::PAT (0)` and `Pid::NULL (0x1FFF)`) instead of stalling clock
     discovery until `STAGING_BYTES_MAX` is exhausted.
4. **Bound `video::timing::Clock::avc` and stop in-place mutation (`kodecs-mpegts/src/video/timing.rs:43-44, 116, 344`)**:
   - Pass `STAGING_BYTES_MAX` (matching `Clock::hevc` at line 181) instead of
     `usize::MAX` to `kodecs_h264::Parser::new` and `split_annex_b`.
   - Clone `avc_ctx` (`kodecs_h264::Parser` implements `Clone` at
     `kodecs-h264/src/syntax/parser.rs:76`) instead of mutating it in place
     before committing.
5. **Add fuzz target and regression tests**:
   - Add a `kodecs-mpegts` fuzz target covering `write.rs` (`splice_lead`,
     `adjust_splice`, `rebase`, `PesPacket::parse`) and `Sections::push` (wired
     into `.github/fuzz-targets.sh`).
   - Run `nix develop --command just ci`, `just semver kodecs-mpegts`, and
     `just rattle-package kodecs-mpegts`.

## Hosts

- linux - run `just ci`, `just semver`, and `just rattle-package`.

## Related

- [mpegts-oom-error-and-allows-tightening](/quest/m2/rattle-advanced-features/mpegts-oom-error-and-allows-tightening.md) - `m2` `Error::OutOfMemory` conversion
- [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md) - `m2` Rust shell shrink
