# [M] Adopt klaw 0.7 cover, ReplayCx::require, parallel, and quotient features across models

## Goal

All `klaw 0.7.0` model suites in `kodecs-srt`, `kodecs-rtmp`, `kodecs-vaapi`,
and `kodecs-pipewire` eliminate redundant `.find()` search passes via single-pass
`.cover()`, replace manual `broken: Option<&'static str>` replay plumbing with
`ReplayCx::require`, and adopt `.parallel()`/`.threads(n)` plus
`.cover_step()` / `Checker::properties()` / `.quotient()` + `.audit()` wherever
measured model runtime or state-space size improves without losing coverage.

Non-goals: changing production codec or protocol behavior; bumping `klaw` past
`0.7.0` (already upgraded in [#624](https://github.com/moq-dev/kodecs/pull/624)).

## Plan

Imported from [#586](https://github.com/moq-dev/kodecs/issues/586) now that
[#624](https://github.com/moq-dev/kodecs/pull/624) upgraded `Cargo.lock` to
`klaw 0.7.0` and migrated an initial subset of models (`kodecs-srt` engine,
`kodecs-rtmp` client history, `kodecs-vaapi` H.264/H.265 DPB, and
`kodecs-pipewire` buffer lease) to `.cover()` / `.cover_quiet()`.

Decided 2026-12-26 (`/quest-import` triage of
[#586](https://github.com/moq-dev/kodecs/issues/586)):

- ✅ Plan one `[M]` test-only adoption quest in `m2` covering the verified
  remaining `klaw 0.7.0` opportunities across `kodecs-srt`, `kodecs-rtmp`,
  `kodecs-vaapi`, and `kodecs-pipewire`, gating `.parallel()` and `.quotient()`
  on before/after measurements (rejected: closing as partially done in `#624`,
  which left 14+ redundant `.find()` passes in SRT and 3 manual `broken`
  structs untouched; splitting into tiny per-crate quests).

Implementation:

1. **Collapse repeated `.find()` witness searches into single-pass `.cover()`**:
   - `kodecs-srt/src/connection/engine/status/model.rs:375-441`: fold
     `shutdown_reaches_each_close`'s 14 separate `.find(...)` passes on
     `Shutdown::new(false)` into `.cover(...)` goals on the existing
     `.live(&closes)` pass in `shutdown_closes` (removing 14 full-graph
     searches).
   - `kodecs-srt/src/protocol/sender/model.rs:475-487`: fold `arq_recovers_loss`'s
     two separate `reaches(...)` `.find()` passes into `.cover(...)` goals on
     `.live(&settles)`.
   - `kodecs-srt/src/protocol/encryption/model.rs:384-426`: fold the 1–2
     separate `reaches(...)` `.find()` passes in `key_rotation_survives_loss`,
     `key_rotation_ignores_replays`, and `key_rotation_expires_before_reuse`
     into `.cover(...)` goals on `.live(&rotates)`.
   - `kodecs-srt/src/connection/model.rs:359-379`: fold
     `calls_reach_what_they_check`'s 4 separate `.find()` history searches over
     `Settled(Calls::Dialed)` / `Settled(Calls::Accepted)` into `.cover(...)`
     goals on the existing `check()` passes (remembering `.cover(...)` fails if
     unreachable, whereas `0.7.0`'s `.find()` returns `Ok(None)`).
2. **Replace manual `broken: Option<&'static str>` replay plumbing with `ReplayCx`**:
   - Convert `kodecs-srt/src/connection/model.rs:68,106,116,282,291`,
     `kodecs-srt/src/listener/model.rs:124,146,151,460,467,480`, and
     `kodecs-rtmp/src/server/test/history.rs:152,174,186,432,441` to report rule
     violations directly through `ReplayCx`—either returning the rule from the
     step into `cx.rule(...)` (matching
     `kodecs-srt/src/connection/engine/model.rs:292-308`) or passing `cx` into
     the step to call `cx.require(holds, "Rule")`—and verify no other `History`
     model retains manual error fields.
   - In `kodecs-srt/src/connection/model.rs`, ensure rules broken during
     pre-loop setup and `Run::settle()` also reach `cx` (not silently dropped
     by `settle()`'s `.is_ok()` / `let _ =` calls), and verify by intentionally
     breaking one settle rule temporarily during testing.
3. **Evaluate `.cover_step()`, `Checker::properties()`, and `.quotient()` + `.audit()`**:
   - Audit SRT models carrying observer-only fields solely for witness
     predicates (`lost_original` in `sender/model.rs`, `replayed_back` in
     `encryption/model.rs`; leave `shutdown_queued` in `status/model.rs` intact
     since it drives `shutdown_sent`, gates `Receive`, and guards
     `ShutdownBeforePlayout`). Keep `.cover_step()`, past-time/deadline
     properties (`Property::once`, `historically`, `since`, `eventually_within`,
     `leads_to_within`, `recoverable`), or `.quotient()` (verified with
     `.audit()`) only where they measurably shrink explored state spaces or
     simplify model code without weakening invariants.
4. **Benchmark `.parallel()` / `.threads(n)` on heavy models**:
   - Measure before/after wall times on SRT `.live()` machines (`Arq`,
     `KeyRotation`, `Shutdown`) and deeper `klaw::history()` suites
     (`kodecs-rtmp` pair depth 12, `kodecs-srt` engine/listener, `kodecs-vaapi`
     H.264/H.265 DPB depth 6) both standalone and under `just test` parallel
     test execution (so nested thread oversubscription does not regress total
     suite time). Adopt `.parallel()` / `.threads(n)` only where measured wall
     time improves cleanly, recording the timings in PR `## Validation`.
5. **Verification**:
   - Verify every existing invariant, liveness property, and witness remains
     checked (spot-check by intentionally breaking a rule or unreachable witness
     temporarily if needed), and run `nix develop --command just ci`.

## Closes

- [#586](https://github.com/moq-dev/kodecs/issues/586)

## Related

- [PR #624](https://github.com/moq-dev/kodecs/pull/624) - upgraded workspace models to `klaw 0.7.0`
