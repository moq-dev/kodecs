# [S] Bypass disabled kodecs-aec stages and zeroize RTSP/WebRTC/RTMP credentials

## Goal

Eliminate unnecessary filterbank latency, FFTs, and dead echo-canceller
allocations in `kodecs-aec` when stages are disabled (plus add `reset()` and
`NoiseSuppressor` `FrameRate` tracking), and tighten credential hygiene across
`kodecs-rtsp`, `kodecs-webrtc`, and `kodecs-rtmp` so secrets are zeroized on
drop and redacted in `Debug`.

Non-goals: fixing `kodecs-aec`'s NaN/overflow state latch (owned by
[aec-nan-recovery-and-fuzz-coverage](/quest/m1/aec-nan-recovery-and-fuzz-coverage.md))
or breaking public semver on published crates.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Place `kodecs-aec` disabled-stage bypass/allocation cleanup and
  RTSP/WebRTC/RTMP credential zeroizing/redaction in `m2` (rejected: mixing
  latency optimization and secret-zeroizing polish into `m1` correctness
  quests).

1. **Skip disabled stages and dead allocations in `kodecs-aec/src/dsp.rs:180-232, 536-637`**:
   - When `high_pass`, `echo_cancellation`, and `noise_suppression` are all
     `false`, skip `api::analyze`/`api::synthesize` so 32 kHz / 48 kHz do not
     incur 126/189 samples of filterbank delay and FIR ripple (matching 16 kHz
     passthrough).
   - When `echo_cancellation == false`, stop allocating `Render`, `Path`, and
     `Canceller` (~146+ KB/ch) and stop executing `render.view`, `path.shift`,
     and `canceller.restart` on unused state (retaining only what `delay_ms`
     telemetry needs if enabled, or gating it cleanly).
   - Construct `Canceller` without large stack copies, add `reset()` on
     `AudioProcessor` and component processors, and track `FrameRate` in
     `NoiseSuppressor` so reusing it across rates never leaves upper-band state
     stale.
   - Replace shell `assert!()` calls on kernel booleans (`dsp.rs:94, 232, 300,
     319, 329, 591, 603, 622, 627`) with typed errors or Rattle-enforced
     invariants.
2. **Tighten credential hygiene in `kodecs-rtsp`, `kodecs-webrtc`, and `kodecs-rtmp`**:
   - Store `kodecs-rtsp/src/auth.rs:10-14` (`Credentials`: `password`,
     `cnonce`) and `kodecs-webrtc/src/ice.rs:15-18, 134`
     (`IceCredentials::password`, `IceAgent::secret`) in `Zeroizing<...>`
     (matching `SrtpKey`, `DtlsIdentity`, and `kodecs-srt::Passphrase`).
   - Redact `tc_url` (which can carry query auth tokens) in
     `kodecs-rtmp/src/server/connect.rs:5` `Debug` output.
3. **Verification**:
   - Run before/after `swole` AEC speed checks (`kodecs-aec-harness`) per
     `AGENTS.md`, plus `nix develop --command just ci`, `just semver`, and
     `just rattle-package`.

## Hosts

- linux - run `just ci`, `just semver`, and `just rattle-package`.

## Related

- [aec-nan-recovery-and-fuzz-coverage](/quest/m1/aec-nan-recovery-and-fuzz-coverage.md) - `m1` NaN recovery bug and fuzz coverage
- [webrtc-dtls-alloc-bounds-and-session-fuzzing](/quest/m1/webrtc-dtls-alloc-bounds-and-session-fuzzing.md) - `m1` `kodecs-webrtc` DTLS bounds and fuzzing
