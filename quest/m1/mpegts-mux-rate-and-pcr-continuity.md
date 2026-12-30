# [S] Make kodecs-mpegts mux_rate::Meter phase-independent and stop bad PCR-only CCs from breaking open PES

## Goal

Fix two real-world stream-handling bugs surfaced while adopting `kodecs-mpegts`
in `moq-dev/moq#14686`: make `mux_rate::Meter`'s constant-vs-variable verdict
invariant to which starting PCR a capture begins on (`#890`), and prevent a
non-compliant adaptation-only (e.g. PCR-only) continuity counter from tearing
down the surrounding open PES access unit while still counting the violation in
TR 101 290 `continuity_count_error` (`#892`).

Non-goals: relaxing payload continuity-counter verification (a genuinely lost
payload packet must still report `Continuation::Broken` on the very next
payload packet); porting the remaining `kodecs-mpegts` scheduler queues to
Rattle (owned by [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md));
changing `moq-dev/moq` (separate downstream PR after release).

## Plan

Decided 2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Fix both `#890` and `#892` in `m1` (coordinating with open PR `#888`,
  which moves `mux_rate` and `health::Continuity` into `.rt`): make
  `mux_rate::Meter` start-phase-independent so `Demux` produces one stable
  verdict regardless of join point (eliminating `moq-mux`'s duplicate side-by-side
  `Meter`), and count non-repeating adaptation-only continuity counters in
  `continuity_count_error` without overwriting `last_cc` or emitting
  `Continuation::Broken` on the open PES (rejected: keeping `#892` strict-only
  and only documenting it; deferring both to `m2`).

1. **Target the live implementation on `main` (coordinate with `#888`)**:
   - Open PR `#888` moves `mux_rate` and `health::Continuity` into native
     Rattle (`.rt`) and adds `klaw` models. Apply these fixes to whichever
     `.rt`/`.rs` home is on `main` when claimed (if `#888` has landed, prove
     in `.rt` and update the `klaw` continuity models; if `#888` has not yet
     landed, apply to the current `.rs`/`.rt` files and add focused unit and
     property tests).
2. **Make `mux_rate::Meter` phase-independent (`#890`)**:
   - Currently `kodecs-mpegts/src/mux_rate.rs` / `mux_rate.rt` anchors every
     `SAMPLE` (`WINDOW / 4`) and `WINDOW` (`2 * PCR_HZ`) boundary to the very
     first PCR observed, causing borderline hardware CBR captures (such as
     `kyrion_dirtystart.ts` in `moq-dev/moq`) to flip between `Constant` and
     `Variable` depending on which PCR starts the meter (56 `Variable` vs 30
     `Constant` across 86 consecutive starting PCRs).
   - Redesign the window evaluation in the proven Rattle core to be invariant
     to start phase — e.g. sliding/overlapping sub-windows or multi-phase
     window voting over bounded fixed-size state (`no_more` / `fallible_allocations`
     preserved, keeping `WAIT` / steady-state latency bounded and still
     rejecting frame-paced VBR bursts/dips).
   - Also evaluate whether `Demux` needs a clean way to start/reset metering
     (or if phase independence alone lets `moq-mux` drop its parallel `Meter`
     completely — prefer making `Demux`'s built-in verdict trustworthy out of
     the box without extra caller knobs if phase independence solves it
     cleanly).
   - Add a regression test exercising a mid-stream CBR capture starting from
     every consecutive PCR and asserting identical verdicts across all starts,
     plus existing VBR burst/dip rejection tests.
3. **Count adaptation-only CC mismatches without seeding or poisoning `last_cc` (`#892`)**:
   - Currently `Continuity::observe` (`kodecs-mpegts/src/health.rs:697-715`, or
     its `.rt` equivalent after `#888`) has two bugs for encoders that stamp a
     non-compliant counter (e.g. constant `0`) on adaptation-only / PCR-only
     packets (`afc == 2`):
     1. A mismatched adaptation-only packet returns `Continuation::Broken` AND
        overwrites `last_cc = Some(cc)`, causing *two* breaks per PCR (on the
        PCR-only packet and on the next payload packet) and dropping the open
        PES access unit at every PCR.
     2. `Continuation::Contiguous if afc == 2 => self.last_cc = Some(cc)` seeds
        `last_cc` when `last_cc` is `None` (at stream join, after a corrupt
        packet, or after a signalled discontinuity), causing the very next
        payload packet (e.g. CC 7) to trigger a false `Broken` and
        `continuity_count_error`.
   - Update `Continuity` and `Multiplex::packet` so:
     - **Only payload packets (`afc & 0x1 != 0`) ever write `last_cc`** (an
       adaptation-only packet never seeds `last_cc` when `None` and never
       overwrites `last_cc` on mismatch).
     - An adaptation-only packet with a mismatched `cc` (without
       `discontinuity_indicator`) returns `Continuation::Contiguous` so open
       PES/PSI reassemblers keep the surrounding valid access unit, while still
       incrementing `PidErrors::continuity_count_error`.
     - **Deduplicate consecutive adaptation-only error counts on a real loss**:
       revisit `adaptation_only_repeats_the_counter_without_advancing_it`
       (`kodecs-mpegts/src/health/test.rs:20`, which starts on a fresh
       `Multiplex` and sends adaptation-only CCs `14, 14, 15, 15` followed by
       payload CC `0`). Under the no-seeding rule, that unseeded sequence now
       produces 0 errors (adaptation-only packets before any payload never seed
       `last_cc`); add/adapt a seeded variant prepending a payload packet with
       CC `14` so `15, 15` is a real mismatch and payload `0` a real gap. Track
       the last seen adaptation-only mismatch separately (e.g.
       `last_adapt_cc: Option<u8>`, cleared on any payload packet or reset) so
       repeated adaptation-only packets with the same mismatched CC (like the
       second `15`) do not double-count, and decide cleanly whether the next
       payload packet (`0`, matching `15 + 1`) avoids double-counting the
       already-counted gap while still returning `Continuation::Broken` to the
       PES reassembler because payload packet `15` was genuinely lost.
     - Keep `discontinuity_indicator` handling intact (a signalled discontinuity
       on an adaptation-only packet still breaks and resets the chain as ISO/IEC
       13818-1 requires).
   - Update `Continuation` and `Totals::continuity_count_error` docs, update
     `adaptation_only_repeats_the_counter_without_advancing_it` and unit tests
     (explicitly covering a stream that starts on, and resumes after corruption
     on, a constant-0 PCR-only packet, plus constant-0 PCR-only packets
     interleaved inside an open PES and immediate break detection on real
     payload loss), and update `klaw` continuity models if `#888` has landed.
4. **Verification**:
   - Run `just rattle-prove` on Linux (if `.rt` changed), commit refreshed
     `kodecs-mpegts/mir/` records, and verify `nix develop --command just ci`,
     `just rattle-package`, `kodecs-mpegts` property/model/fuzz-replay tests,
     and `just bench main -- -p kodecs-mpegts`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just bench`.

## Closes

- [#890](https://github.com/moq-dev/kodecs/issues/890)
- [#892](https://github.com/moq-dev/kodecs/issues/892)

## Related

- [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md) - open PR `#888` moves `mux_rate` and `health::Continuity` into `.rt`
