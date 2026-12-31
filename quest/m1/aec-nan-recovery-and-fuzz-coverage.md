# [S] Fix kodecs-aec NaN/overflow recovery latch and expand fuzz and WASM parity

## Goal

Ensure `kodecs-aec`'s `Canceller::block` overflow/NaN recovery resets all
echo-canceller state so non-finite values cannot stay latched across recovery,
and close `kodecs-aec-harness`'s fuzzing (`limiter: false`, stage toggles,
runtime setters) and wasm32 full-call parity gaps.

Non-goals: bypassing the filterbank when stages are disabled or skipping echo
allocations when `echo_cancellation == false` (tracked in
[aec-bypass-and-secret-zeroizing](/quest/m2/rattle-advanced-features/aec-bypass-and-secret-zeroizing.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Keep the concrete NaN/overflow state-latch bug and missing `limiter:
  false` fuzz coverage in `m1`, moving disabled-stage latency/allocation
  optimization to `m2` (rejected: mixing performance/API polish into the
  correctness fix).

1. **Reset all secondary fields on overflow/NaN recovery (`kodecs-aec/src/echo.rt:163-171`)**:
   - When `!(left < 1e15 && other < 1e15)` triggers, also reset `self.agreed`,
     `self.estimated`, `self.end`, `self.late`, `self.decay`, `self.ahead`,
     `self.behind`, `self.lost`, and `self.choice` (e.g., via a shared reset
     helper matching `Canceller::new()`), preventing any `NaN`/`Inf` written on
     the preceding block from staying latched.
   - Add a regression test feeding extreme/non-finite inputs (with
     `limiter: false` and `limiter: true`) followed by clean speech and
     asserting finite recovery.
2. **Close `kodecs-aec-harness` fuzzing and WASM parity gaps**:
   - Update `kodecs-aec-harness/src/lib.rs` so `aec_cancel` fuzzes arbitrary
     stage-toggle combinations (including `limiter: false`), runtime
     `set_noise_suppression_aggressiveness`/`set_agc_target_level` calls, and
     invalid channel/frame dimensions; and `aec_ns_agc2` fuzzes
     `set_aggressiveness`/`set_target_level` (`0.0`, `1.0`, `NaN`) and
     mismatched stereo plane lengths.
   - Run `whole_call()` / `long_capture()` in
     `kodecs-aec-harness/examples/parity.rs` on wasm32.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-aec/mir/`
     records.
   - Run before/after `swole` AEC speed checks (`kodecs-aec-harness`) per
     `AGENTS.md`, plus `nix develop --command just ci` and
     `just rattle-package kodecs-aec`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Related

- [aec-bypass-and-secret-zeroizing](/quest/m2/rattle-advanced-features/aec-bypass-and-secret-zeroizing.md) - `m2` disabled-stage bypass, dead echo allocation removal, and `reset()` API
