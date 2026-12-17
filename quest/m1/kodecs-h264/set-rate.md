# [S] Retune kodecs-h264 encoder rate in place

## Goal

Add `Encoder::set_rate(&mut self, rate: Rate) -> Result<(), Error>` to
`kodecs-h264` so callers can change target bitrate, fixed QP, and rate mode
(`Variable`, `Constant`, `Quantizer`) on a running encoder in place without
rebuilding the encoder or forcing an IDR keyframe, while strictly enforcing the
initial SPS level's `MaxBR`.

Non-goals: dynamically raising the SPS `level_idc` or emitting a new SPS/PPS
mid-stream, changing `Encoder::new` or `Config::level` semantics, or altering
the macroblock coder or Verus-verified surface.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#362](https://github.com/moq-dev/kodecs/issues/362)): ✅ add
`Encoder::set_rate(&mut self, rate: Rate) -> Result<(), Error>` enforcing the
initial SPS `level_idc`'s `MaxBR` (rejected: a bitrate-only `set_bitrate`
method; allowing bitrates past the initial SPS level's `MaxBR`). Additive API
on `kodecs-h264` (no breaking semver bump).

Downstream context: needed by `moq-dev/moq`'s software H.264 backend
([moq-dev/moq#12429](https://github.com/moq-dev/moq/pull/12429),
`quest/0.22.x/media-transport-bench/kodecs-h264-backend.md`) so `moq-video`'s
`set_bitrate` updates live congestion-control targets without rebuilding the
encoder or emitting keyframe bursts.

- **Public API & validation (`kodecs-h264/src/encode/mod.rs`)**:
  - Add `pub fn set_rate(&mut self, rate: Rate) -> Result<(), Error>` on
    `Encoder`.
  - Validate `rate` before mutating any state (so a failed call leaves the
    encoder and `self.config` unchanged):
    - `Rate::Quantizer(qp)`: return `Err(Error::Range)` when `qp > 51`.
    - `Rate::Variable { bitrate }` / `Rate::Constant { bitrate }`: `NonZeroU32`
      already enforces a non-zero bitrate; look up `self.sps.level`'s `MaxBR`
      in `LEVELS` and return `Err(Error::Level)` when
      `u64::from(bitrate.get()) > 1000 * max_br`.
  - Update `self.config.rate = rate` on success so `Encoder::config()` reflects
    the active rate. Document on `set_rate` / `config` that `config().level()`
    reflects the current `Config` rather than the stream's fixed initial SPS
    level (for example, switching from a high bitrate to `Rate::Quantizer` can
    make `config().level()` report a lower level than the emitted SPS).
  - Do not touch `self.sps`, `self.pps`, `self.frames`, `self.frame_num`, or
    `self.reference`; the next `encode(..., false, ...)` call continues as a P
    picture without emitting an IDR (`SliceHeaderBuilder` already encodes
    `slice_qp_delta` relative to `self.pps.pic_init_qp`).
- **Rate controller retuning (`kodecs-h264/src/encode/rate.rs`)**:
  - Add an in-place retune method on `Control` taking only `(bitrate: NonZeroU32, constant: bool)`
    (e.g. `Control::set(&mut self, bitrate: NonZeroU32, constant: bool)`, not
    re-accepting `fps` so `frame` and `window` can never diverge), used when
    switching between `Variable` and `Constant` or changing bitrate within
    either mode:
    - Update `self.constant = constant`, compute `ratio = new_buffer / old_buffer`,
      and scale `self.frame *= ratio` and `self.buffer = new_buffer`.
    - Rescale and clamp `self.fill` proportionally to the new buffer:
      `(self.fill * ratio).min(new_buffer)` so lowering the
      bitrate does not leave `fill > buffer` and drive `Constant` mode's
      `room()` (`self.buffer - self.fill`) deeply negative (which would pin QP
      to 51 for seconds while draining the old occupancy).
    - Preserve learned IDR/P complexity `models`, `last`, `window`, `least`,
      and `caps` across bitrate and `Variable`/`Constant` changes so the first
      frames after retuning keep accurate complexity predictions.
  - Handle mode switches cleanly in `Encoder::set_rate`:
    - `Spend::Rate(control)` -> `Rate::Variable` / `Rate::Constant`: retune
      `control` in place.
    - `Spend::Fixed(_)` -> `Rate::Variable` / `Rate::Constant`: construct a
      fresh `Control::new(bitrate, constant, self.config.fps, macroblocks, caps)`
      using `au_bits(self.sps.level, self.config.fps, macroblocks)`.
    - Any mode -> `Rate::Quantizer(qp)`: switch `self.spend` to
      `Spend::Fixed(qp)`.
- **Docs & unit tests**:
  - Update docs stating rate is fixed for the encoder's lifetime:
    `kodecs-h264/src/encode/rate.rs` (`Rate` doc comment),
    `kodecs-h264/src/encode/mod.rs` (`Encoder::config` doc comment, also noting
    that `config().level()` can differ from the stream's initial SPS level
    after `set_rate`), and `kodecs-h264/MIGRATE.md` (keeping the `0.4 -> 0.5`
    note accurate for `0.5.0` while noting `Encoder::set_rate` was added in a
    later `0.5.x` release).
  - Add unit tests in `kodecs-h264/src/encode/test.rs` (and/or `rate.rs`)
    covering:
    - `Variable` and `Constant` bitrate drops and raises (verifying output rate
      tracks the new target and `Constant` mode does not pin QP to 51 after a
      sharp drop).
    - `Quantizer` retuning (`q1 -> q2`) and round-trip mode switches
      (`Variable <-> Constant <-> Quantizer`), confirming decoded output is
      valid and `Encoder::config().rate` updates.
    - `Error::Range` for `Quantizer(52)` and `Error::Level` when a new bitrate
      exceeds the initial SPS level's `MaxBR`, verifying state and `config()`
      stay unchanged on error.
    - No IDR / SPS / PPS emitted on `encode(..., false, ...)` immediately after
      `set_rate`.
  - Run `nix develop --command just ci`.

## Closes

- [#362](https://github.com/moq-dev/kodecs/issues/362)
