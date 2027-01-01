# [M] Fix H.264 live rate-control cold-start IDR burst and frequent-IDR overshoot

## Goal

Bound `kodecs-h264`'s live rate controller (`kodecs-h264/src/encode/rate.rs`)
so untrained cold-start IDR frames do not emit multi-hundred-kilobyte
serialization bursts (~350 KB at 4 Mbps) and frequent forced keyframes (2–6 Hz)
do not overshoot the configured target bitrate by 2–3×—while preserving
steady-state compression quality, recovery speed, zero-delay one-frame-in /
one-access-unit-out emission, and a bounded number of re-encodes per IDR—and
add deterministic rate-control edge-case tests in
`kodecs-h264/src/encode/test.rs`, closing
[#1004](https://github.com/moq-dev/kodecs/issues/1004).

Non-goals: introducing multi-frame lookahead, B-frames, or offline VOD rate
control (`VISION.md` real-time-only guardrail); moving `f64` rate-control
heuristics into `.rt`; or modifying downstream `moq-dev/moq` ABR policy
(tracked separately in `moq-dev/moq#15155` and `#15156`).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Schedule [#1004](https://github.com/moq-dev/kodecs/issues/1004) in `m1`
  ahead of `m2` polish because ~350 KB cold-start IDRs actively trigger ABR
  thrash downstream (`moq-dev/moq#15156`, 0 decoded 720p frames across 130
  attempts vs OpenH264's 75 ms startup) and directly violate `VISION.md`'s
  real-time latency-first bet.

1. **Tighten live IDR budgeting, `Rate::Variable` room, and retry bounds in
   `kodecs-h264/src/encode/rate.rs`**:
   - Audit `Control::new`, `Control::set`, `Control::qp`, `Control::room`, and
     `Control::retry` (`kodecs-h264/src/encode/rate.rs:140-235`):
     - Currently `buffer = bitrate` (1 full second: 500 KB at 4 Mbps),
       `qp(idr = true, last = None)` gives frame 0 `space / 4.0` (125 KB) on an
       untrained `Model::new(1.0)`, and `Rate::Variable` `room(idr = true)`
       allows up to the full 1-second `self.buffer` before `retry()` triggers.
     - Tighten the live real-time IDR cap and `room(idr)` ceiling for both
       `Rate::Constant` and `Rate::Variable` so an untrained cold-start IDR
       retries immediately instead of emitting a 300–400 KB spike, and ensure
       short-GOP forced keyframes (`key = true` at 2–6 Hz) charge and respect
       VBV occupancy without overshooting configured bitrate 2–3×.
     - Verify `Control::set` rescales/clamps VBV state so an abrupt downward
       `set_rate` immediately before a forced IDR enforces the new lower rate
       on that very IDR.
     - Confirm the tighter cap does not cause sustained post-IDR undershoot,
       QP oscillation, or degraded steady-state BD-rate on normal 2-second GOPs.
2. **Add deterministic rate-control edge-case tests in
   `kodecs-h264/src/encode/test.rs`**:
   - Keep existing `rate_control_of` tests (`kodecs-h264/src/encode/test.rs:1023-1100`)
     and add deterministic tests for both `Rate::Constant` and `Rate::Variable`
     covering all five regimes from `#1004`:
     1. Cold-start 720p IDR size bound on high-detail / textured / synthetic
        sharp-edge frames (untrained model).
     2. Frequent forced keyframes (e.g. keyframe every 5–10 frames / 3–6 Hz)
        bounding actual average bitrate near target.
     3. Low bits-per-pixel / severe congestion (`1280x720@30fps` at
        `300–700 kbps` and `320x180@30fps` at `150–400 kbps`) verifying steady
        tracking without oscillation.
     4. Abrupt mid-stream downward `set_rate` (`4 Mbps -> 500 kbps` and
        `4 Mbps -> 300 kbps`) immediately before a forced IDR.
     5. High-contrast synthetic barcode / dark-cinema / screen-share frame 0
        where `Model::new(1.0)` underpredicts complexity.
3. **Verify quality, speed, and compliance**:
   - Run `nix develop --command just compression` (recording before/after
     BD-rate across camera, screen, and slides in PR `## Validation` per
     `AGENTS.md`), `nix develop --command just bench origin/main` for H.264
     encode speed, `nix develop --command just reference`, and
     `nix develop --command just ci`.

## Hosts

- linux - run `just compression`, `just bench origin/main`, `just reference`, and `just ci`.

## Closes

- [#1004](https://github.com/moq-dev/kodecs/issues/1004)

## Related

- [moq-dev/moq#15156](https://github.com/moq-dev/moq/issues/15156) - downstream ABR upgrade thrashing triggered by ~350 KB `kodecs-h264` cold-start IDRs
- [moq-dev/moq#15155](https://github.com/moq-dev/moq/issues/15155) - downstream `moq-mux::rate::Policy` headroom interaction
