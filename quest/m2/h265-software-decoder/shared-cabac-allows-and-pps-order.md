# [M] Share one proven CABAC engine in rbsp, tighten kodecs-h265 Allows.antt, and support PPS-before-SPS

## Goal

Clean up the three architectural and conformance debts left by `#870` before
[transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md)
and [inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md)
build on top of `kodecs-h265`: extract one shared proven CABAC arithmetic
decoder and its `.antt` proofs into `rattle/rbsp` (deleting the duplicated copy
between `kodecs-h264` and `kodecs-h265`, closing `#877`), move `kodecs-h265`'s
`specs/Allows.antt` off crate-root infallible `allocations` to a fail-closed
`no_more` / `fallible_allocations` policy, and resolve PPSs on activation so
streams delivering a PPS before its SPS decode cleanly (adding
`VPSSPSPPS_A_MainConcept_1` to `inputs/h265-conformance.txt`, closing `#878`).

Non-goals: implementing HEVC inverse transforms, intra prediction, inter MC, or
loop filters (owned by sibling quests); changing `kodecs-h264`'s public API or
99/99 H.264 conformance output; hiding `kodecs-h265::decode` or making
`ParseError` `#[non_exhaustive]` (owned by
[prerelease-api-and-semver-hardening](/quest/m1/prerelease-api-and-semver-hardening.md)).

## Plan

Decided 2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Sequence CABAC engine deduplication (`#877`), `kodecs-h265` `Allows.antt`
  tightening, and PPS-before-SPS (`#878`) as a prerequisite quest ahead of
  [transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md)
  and [inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md) so
  every subsequent H.265 decoder module builds on the shared proven CABAC core
  and a fail-closed `Allows.antt` default instead of compounding duplication
  and unchecked `allocations` (rejected: leaving CABAC duplicated as a parallel
  follow-up; skipping CABAC deduplication).
- ✅ Report a valid PPS arriving before its SPS as
  `Unit::PendingPps { id, sps_id, nalu }` (breaking alongside `#870`'s
  unreleased `0.6 -> 0.7` bump), return `Ok(pps_id)` from `parse_pps`, and
  eagerly parse pending PPSs in `parse_sps` when their SPS arrives (dropping
  malformed pending PPSs without failing the SPS, while leaving already-parsed
  PPSs on the lazy `stale`/`refresh_pps` path) (rejected: returning
  `Unit::Other`; changing `Unit::Pps.pps` to `Option<Arc<Pps>>`).

1. **Extract one shared proven CABAC engine into `rattle/rbsp` (`#877`)**:
   - Move the common H.264/H.265 CABAC arithmetic decoder (`engine.rt` —
     register transitions, packed LPS range / state transition tables, normal
     decision, bypass, `bypasses`, and terminate bins) and its proofs
     (`Registers.antt`, `States.antt`, `Decision.antt`, `Steps.antt`,
     `Bins.antt`, and shared list helpers) into `rattle/rbsp` (under `no_more`
     in `rattle/rbsp/specs/Allows.antt`).
   - **Settle the shared `terminate` contract**: keep H.264's typestate-safe
     `terminate(self) -> Terminated<'a>` (`Next(Engine<'a>) | End(usize)`) on
     the shared `rbsp` `Engine<'a>` (plus H.265's `bypasses(&mut self, u32) -> u32`),
     giving H.265 the same compile-time non-reuse guarantee after a terminating
     bin instead of weakening H.264 to `&mut self -> bool`. Have H.265's
     `decode/cabac.rt` hold `Option<Engine<'a>>` (or transition through
     `Terminated`).
   - **Coordinate with H.264's Rust shell / `#837`**: if
     `kodecs-h264/src/decode/cabac.rs` still exists when this quest lands
     (before `#837` removes it), keep thin re-export wrappers in `kodecs-h264`
     so `kodecs-h264`'s `snek.toml` exports and `impl Terminated` in
     `decode/cabac.rs:10` keep compiling; once `#837` lands, `kodecs-h264`'s
     Rattle decoder modules import `rbsp`'s CABAC engine directly.
   - Delete the duplicated `kodecs-h264/src/engine.rt` +
     `kodecs-h264/proofs/{Registers,States,Decision,Steps,Bins}.antt` and
     `rattle/kodecs_h265/src/decode/engine.rt` +
     `rattle/kodecs_h265/proofs/Decode/{Registers,States,Decision,Steps,Bins}.antt`,
     keeping codec-specific context tables, initialization, and binarizations
     in each codec.
   - Preserve `kodecs-h264` 99/99 ITU-T H.264.1 conformance, H.264 CABAC decode
     benchmarks (zero regression), and `kodecs-h265` CABAC/CTU syntax tests.
2. **Tighten `kodecs-h265/specs/Allows.antt` off crate-root infallible `allocations`**:
   - Currently `rattle/kodecs_h265/specs/Allows.antt` is 98 lines long and
     still defaults to `("", allocations)` with 3 more explicit infallible
     `allocations` holes (`parser::parse_slice`, `decode::ctu::impl-Ctu::record`,
     `decode::scope::check_scope`) — allowing any new `.rt` function to
     allocate infallibly by accident.
   - Switch the crate root to `("", fallible_allocations)` (or `("", no_more)`
     with compact module-level `fallible_allocations` scopes for constructors,
     drops, and parameter-set parsers), converting any remaining infallible
     allocations (`parser::parse_slice`, `decode::scope::check_scope`,
     `decode::ctu::impl-Ctu::record`, and header/parameter-set parsers) to
     fallible `try_*` allocation or zero-alloc borrowing so zero unchecked
     `allocations` entries remain (keep `decode::{engine,cabac,contexts,residual,syntax}`
     and `dpb` strictly `no_more`, and collapse redundant per-derived-method
     lines where module-level `no_more` already covers them).
3. **Support PPS arriving before its SPS (`#878`)**:
   - In `kodecs-h265`'s `Parser` (`rattle/kodecs_h265/src/parser.rs` and
     `parser.rt`), when `parse_pps` sees a PPS whose referenced `sps_id` is not
     yet present, retain its validated unescaped syntax bytes (`pps_syntax`
     already checks escape sequences and reads `(pps_id, sps_id)`) as a pending
     entry keyed by `pps_id` rather than failing immediately with
     `ParseError::MissingSps`.
   - When `parse_sps` installs an SPS, eagerly parse any pending PPSs naming
     that `sps_id` so they become active parsed PPSs immediately; if a pending
     PPS turns out to be malformed against that SPS, drop that pending PPS
     without failing `parse_sps` (leave already-parsed PPSs on the existing
     lazy `stale = true` / `refresh_pps` path on SPS replacement).
   - **Settle the public API result for a pending PPS**:
     - `Parser::pps(id)` returns `None` while the PPS is pending (and returns
       `Some(Arc<Pps>)` immediately after `parse_sps` installs its referenced
       SPS and resolves it).
     - `Parser::parse_pps` returns `Ok(pps_id)` when storing a valid pending PPS.
     - Add `Unit::PendingPps { id: u8, sps_id: u8, nalu: Nalu<'a> }` (instead
       of calling `self.pps(id).expect("stored PPS")` in `parse_pps_unit` or
       turning `Unit::Pps.pps` into `Option`), so `parse`/`parse_unit`/`next`
       never panic and parsed vs pending PPS states stay type-distinct. Mark
       the commit breaking (`!:` / `BREAKING CHANGE:`) and update `MIGRATE.md`
       (landing while `kodecs-h265` already carries an unreleased `0.6 -> 0.7`
       breaking bump). Update `parameter_sets_bind` in
       `rattle/kodecs_h265/src/tests.rs` and audit every exhaustive `Unit` /
       `MissingSps` caller across the workspace and demo: `kodecs-mpegts`,
       `kodecs-h264-reference`, `kodecs-vaapi/src/decode/h265.rs:223-227`, and
       `demo/wasm/src/lib.rs:118-146` (verify with `just demo-build`).
   - Still fail loudly with `ParseError::MissingSps` when a slice activates a
     PPS whose SPS has still never arrived, and still evict/reject malformed
     PPS syntax when activated or parsed.
   - Add `VPSSPSPPS_A_MainConcept_1` to `inputs/h265-conformance.txt` and add a
     unit test covering PPS-before-SPS arrival, `Unit::PendingPps`,
     `Parser::pps(id)` transition from `None` to `Some` upon `parse_sps`,
     malformed pending PPS eviction without failing `parse_sps`, slice
     activation, and missing-SPS slice refusal.
4. **Verification**:
   - Run `just rattle-prove` on Linux across `rbsp`, `kodecs-h264`, and
     `kodecs-h265` (and any other `rbsp` dependents if `rbsp`'s digest changes),
     committing refreshed `mir/` records.
   - Run `nix develop --command just ci` (including `just reference` and
     `h265_intra`), `just rattle-package`, `wasm32 +simd128` checks, and
     H.264/H.265 fuzz corpus replays.

## Hosts

- linux - run `just rattle-prove`, `just reference`, `just ci`, and `just rattle-package`.

## Closes

- [#877](https://github.com/moq-dev/kodecs/issues/877)
- [#878](https://github.com/moq-dev/kodecs/issues/878)

## Related

- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md)
- [decoder-core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - Wave 3 H.264 slice decoder; imports the shared `rattle/rbsp` CABAC engine once this lands
- [prerelease-api-and-semver-hardening](/quest/m1/prerelease-api-and-semver-hardening.md) - hides `kodecs-h265::decode` and marks `ParseError` `#[non_exhaustive]`
- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - may move `rattle/kodecs_h265` to `kodecs-h265/`
