# [S] Add Encoder::set_bitrate to kodecs-mediafoundation

## Goal

Add `Encoder::set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error>`
to `kodecs-mediafoundation` with `ICodecAPI::IsModifiable` capability checking,
ordered peak/mean/buffer updates with rollback, honest `Applied` and
stream-change config updates, and Windows hardware verification of mid-stream
retuning without forcing keyframes.

Non-goals: reopening the MFT on bitrate changes (which forces a keyframe),
forcing a keyframe on retune, changing rate-control mode (`Capped` <->
`Constant`) mid-stream, or migrating `moq-dev/moq`'s `moq-video` (downstream PR
after publish).

## Plan

Decided 2026-12-30 (triage, `/quest-import` of
[#921](https://github.com/moq-dev/kodecs/issues/921)):

- ✅ Add capability-checked `Encoder::set_bitrate(&mut self, bitrate:
  NonZeroU32) -> Result<(), Error>` matching the four sibling hardware video
  encoders (`kodecs-nvenc`, `kodecs-videotoolbox`, `kodecs-mediacodec`,
  `kodecs-vaapi`, plus `kodecs-h264::Encoder::set_rate`) and unblocking
  `moq-dev/moq`'s `moq-video` Windows migration
  (`rs/moq-video/src/encode/backend/mod.rs:124-132`,
  `mediafoundation.rs:335-385,876-887`), using `IsModifiable` pre-checks and
  rollback on partial `SetValue` failure.
  - Rejected: making callers reopen `Encoder` on every congestion-control step
    — forces an unwanted keyframe on every bitrate adjustment and breaks
    `moq-video` parity.
  - Rejected: best-effort / infallible `set_bitrate` ignoring `HRESULT`s —
    silently drifts `applied()` from actual MFT rate control, violating
    `AGENTS.md`'s fail-loud rule.
  - Rejected: unconditionally ending (`self.ended = true`) the encoder session
    when an MFT reports `IsModifiable != S_OK` — prevents callers from catching
    `Error::Unsupported` and continuing to encode or cleanly falling back to
    reconfigure.

### Implementation steps

1. **Pure knob-sequencing and rollback planner in
   `kodecs-mediafoundation/src/policy.rs`**:
   - Define a platform-independent planner taking `(mode: Mode, current:
     NonZeroU32, target: NonZeroU32, current_buffer: Option<NonZeroU32>,
     frame_rate: FrameRate, buffer_modifiable: bool)` and emitting the exact
     sequence of `(Knob, u32)` writes plus their prior values for rollback:
     - `Mode::PeakConstrainedVbr` raise (`target > current`): `[Peak, Mean]`
       (raise ceiling before mean so mean never exceeds peak).
     - `Mode::PeakConstrainedVbr` cut (`target < current`): `[Mean, Peak]`
       (lower mean before ceiling for the same invariant).
     - `Mode::Cbr`: `[Mean]`.
     - Append `[Buffer(policy::buffer_bytes(target, frame_rate))]` if and only
       if `current_buffer.is_some() && buffer_modifiable`.
   - Add unconditional Linux CI unit tests in `src/test.rs` covering raises,
     cuts, no-op equal bitrate, `PeakConstrainedVbr` vs `Cbr`, modifiable vs
     non-modifiable buffer, and reverse-order rollback lists after a failure at
     each step.
2. **Implement `Encoder::set_bitrate` in
   `kodecs-mediafoundation/src/mf/encode.rs`**:
   - Public signature:
     `pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error>`;
     document explicitly that it **never forces a keyframe**.
   - Check `if self.ended { return Err(Error::Ended); }` first, then
     short-circuit `if bitrate == self.applied.bitrate { return Ok(()); }`.
   - Add `is_modifiable(api: &ICodecAPI, key: &GUID) -> bool` mirroring
     `supports()` (`src/mf/encode.rs:358-362`): call the raw vtable
     `(Interface::vtable(api).IsModifiable)(Interface::as_raw(api), key) ==
     S_OK` (never `Result::is_ok()`, because `windows = "0.62"` treats
     `S_FALSE` as `Ok(())`).
   - Pre-check `is_modifiable` on `CODECAPI_AVEncCommonMeanBitRate` (and
     `CODECAPI_AVEncCommonMaxBitRate` when `self.applied.mode ==
     Mode::PeakConstrainedVbr`). If any required knob is not modifiable, return
     `Err(Error::Unsupported(...))` *without* mutating the MFT, `self.config`,
     `self.applied`, or `self.ended`.
   - Execute the planned `SetValue` sequence. On a mid-sequence `SetValue`
     error:
     - Attempt reverse-order rollback of already-written knobs back to their
       previous values.
     - If rollback succeeds, leave `self.config`, `self.applied`, and
       `self.ended = false` intact and return the original error.
     - If rollback fails, set `self.ended = true` (preventing silent
       half-updated rate-control drift) and return the error.
   - On full success:
     - Update `self.config.rate_control` preserving `Capped`/`Constant` (so
       `Step::StreamChange` -> `set_output_type(&self.mft, &self.config)` at
       `src/mf/encode.rs:284` re-applies the retuned bitrate, not the initial
       one).
     - Update `self.applied.bitrate = bitrate`, and update
       `self.applied.buffer` *only* when `CODECAPI_AVEncCommonBufferSize` was
       actually modified.
3. **Windows hardware verification and CI**:
   - Add `#[ignore = "requires Media Foundation hardware MFT"]` tests in
     `kodecs-mediafoundation/tests/hardware.rs` for both H.264 and H.265
     covering:
     - raises, cuts, repeated calls, and no-op same-bitrate calls;
     - `applied()` truthfulness before and after retuning;
     - verifying retuning mid-stream does *not* force a keyframe (via
       `EncodedFrame::keyframe`);
     - measured bitrate convergence on a busy synthetic scene after a cut/raise
       (analogous to `moq-video`'s `quality_under_a_cap`);
     - recording empirical `IsModifiable` results and `HRESULT` behavior on a
       real Windows hardware MFT in PR `## Validation`.
   - Run native Windows `just ci` + ignored hardware tests on `windows`, and
     `nix develop --command just ci` on Linux.

## Hosts

- windows - real Media Foundation H.264/H.265 hardware encoder retuning verification

## Closes

- [#921](https://github.com/moq-dev/kodecs/issues/921)

## Related

- [#852](https://github.com/moq-dev/kodecs/pull/852) - PR that created `kodecs-mediafoundation`
- [kodecs-mediafoundation-interlaced](/quest/m2/platform-hw-backends/kodecs-mediafoundation-interlaced.md) - sibling `kodecs-mediafoundation` follow-up for `moq-video` parity
