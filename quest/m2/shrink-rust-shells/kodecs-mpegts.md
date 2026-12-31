# [M] Shrink kodecs-mpegts's Rust protocol shell into native Rattle

## Goal

Move the remaining ~6,000 lines of non-trivial transport-stream protocol logic
in `kodecs-mpegts`'s Rust shell (`write.rs`, `psi.rs`, `packet.rs`
`SectionReassembler`, `step.rs`, `release_clock.rs`, and `pes.rs`) into its
proven native Rattle core under `specs/Allows.antt`, deleting the 15+
`#[expect(clippy::arithmetic_side_effects, clippy::indexing_slicing)]` blocks
and keeping only a thin `#[forbid(unsafe_code)]` Rust adapter.

Non-goals: breaking `kodecs-mpegts` public semver or weakening any existing
`no_more` entry in `kodecs-mpegts/specs/Allows.antt`.

## Plan

1. **Wait for `m1` parser/packetizer regression tests**
   ([mpegts-scte35-sections-and-pat-bugs](/quest/m1/mpegts-scte35-sections-and-pat-bugs.md))
   so the rewrite inherits SCTE-35 `splice_lead`, `Sections::push`, PAT, and
   AVC timing tests and fuzzing.
2. **Port protocol modules into `kodecs-mpegts/src/*.rt`**:
   - Port TS packetizer, PES/section writer, PES `rebase`, and SCTE-35
     `splice_lead`/`adjust_splice` (`write.rs`, 374 LOC).
   - Port `PatAssembler`, `Pmt::parse`, `encode_pat`/`encode_pmt` (`psi.rs`,
     447 LOC) and `SectionReassembler` (`packet.rs`, 456 LOC).
   - Port `Headers`/`Steps` lookahead (`step.rs`, 615 LOC), `release_clock::Clock`
     (`release_clock.rs`, 465 LOC), and `Header`/`Pes`/`Sections` (`pes.rs`,
     358 LOC).
   - Certify pure wire/header helpers under `no_more` and dynamic buffers
     under `fallible_allocations` in `kodecs-mpegts/specs/Allows.antt`.
3. **Delete Rust arithmetic/indexing suppressions and verify**:
   - Remove the `#[expect(clippy::arithmetic_side_effects, clippy::indexing_slicing)]`
     blocks across the shrunk Rust shell.
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-mpegts/mir/`
     records, and run `nix develop --command just ci`,
     `just semver kodecs-mpegts`, and `just rattle-package kodecs-mpegts`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, and `just rattle-package`.

## Related

- [mpegts-scte35-sections-and-pat-bugs](/quest/m1/mpegts-scte35-sections-and-pat-bugs.md) - `m1` parser/SCTE-35 fixes to inherit
- [mpegts-oom-error-and-allows-tightening](/quest/m2/rattle-advanced-features/mpegts-oom-error-and-allows-tightening.md) - `Error::OutOfMemory` propagation
