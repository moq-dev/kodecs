# [S] Fix rattle/rbsp BitReader stop-bit edge bugs and add direct harness tests

## Goal

Fix three edge-case bugs in `rattle/rbsp/src/bits.rt` (`peek16` on escaped
`ebsp_before_stop` readers, `has_more` scanning past `self.end`, and
`ebsp_before_stop` stripping forbidden trailing `00 00 00` / `00 00 00 03`),
verify reachability from downstream Rattle callers (`kodecs-h264`, `kodecs-h265`,
`kodecs-aac`, `kodecs-mpegts`, `kodecs-rtsp`), and add direct unit/property
tests in `kodecs-rbsp-harness` for `BitReader`, `Engine`, `annex_b::split`, and
`escape`.

Non-goals: changing start-code SIMD algorithms or weakening
`rattle/rbsp/specs/Allows.antt`.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Land `rattle/rbsp` fixes early in `m1` because `rattle/rbsp` feeds five
  Rattle crates (`kodecs-aac`, `kodecs-h264`, `kodecs-h265`, `kodecs-mpegts`,
  `kodecs-rtsp`) and refreshes their MIR digests; confirm caller reachability
  with targeted regression tests in both `kodecs-rbsp-harness` and affected
  callers (rejected: deferring `rbsp` behind the five downstream crate quests
  and churning MIR twice).

1. **Fix `BitReader` stop-bit bugs in `rattle/rbsp/src/bits.rt`**:
   - **`peek16` (`bits.rt:215-234`)**: when `self.escaped == true` and
     `self.left() < 16` (e.g., from `ebsp_before_stop`), mask off bits past
     `self.end` just as `peek16_at_end()` does for unescaped readers so
     trailing/stop bits never leak into `peek16()`.
   - **`has_more` (`bits.rt:369-382, 455-475`)**: bound the byte scan
     (`unread()` / `all_zero_from`) to `self.end` instead of `self.data.len()`,
     so calling `has_more()` on `before_stop` / `ebsp_before_stop` readers does
     not treat the stop bit or trailing bytes past `self.end` as remaining data.
   - **`ebsp_before_stop` (`bits.rt:93-111`)**: check for forbidden `00 00 00`
     / `00 00 01` / `00 00 02` sequences across the stripped trailing padding
     (e.g., `[0x80, 0x00, 0x00, 0x00, 0x03]` contains forbidden `00 00 00`) so
     invalid trailing EBSP bytes cannot become `valid = true` (reachable via
     `kodecs-h264/src/parser.rt:263` on length-prefixed slices).
2. **Add direct `kodecs-rbsp-harness` tests**:
   - Currently `kodecs-rbsp-harness` tests only `rbsp::start_code::find`.
   - Add tests covering `BitReader` (`new`, `ebsp`, `before_stop`,
     `ebsp_before_stop`, `peek16`, `has_more`, `finish_extension`, escaped vs
     unescaped equivalence), `Engine`, `annex_b::split`, and `escape`, plus a
     downstream `kodecs-h264` regression test for trailing `00 00 00 03` slices.
3. **Verification**:
   - Run `just rattle-prove` on Linux to refresh `rattle/rbsp` and its five
     Rattle dependents' `mir/` records.
   - Run before/after `swole` H.264 decode checks if `peek16` changes hot-path
     codegen (`AGENTS.md`).
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just reference`, and `just rattle-package`.
