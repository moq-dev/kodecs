# [S] Stop multi-frame packets from latching kodecs-opus to mono

## Goal

Prevent 40/60 ms Hybrid and >60 ms SILK stereo packets from permanently
latching `kodecs-opus` to mono for the rest of the session (including across
`Encoder::reset()`), fixing the `moq-audio` bitrate-recovery regression against
0.1.0. Non-goal: changing single-frame or CELT bitrate-switching behavior.

## Plan

Culprit PR: [#126](https://github.com/moq-dev/kodecs/pull/126) (ported libopus
1.6.1's `encode_multiframe_packet` latch in `kodecs-opus/src/safe/encoder/mod.rs:674-679`,
replacing 1.3.1's restore behavior).

Settled decision (2026-12-06, `/quest-import` of
[#173](https://github.com/moq-dev/kodecs/issues/173)):

- ✅ Fix locally now by preventing multi-frame delayed stereo-to-mono
  transitions from persisting channel forcing across later packets (matching
  libopus 1.3.1's behavior, implemented here by deleting `force_mono` as noted
  below), documenting the single intentional divergence from C libopus 1.6.1 in
  `kodecs-opus` and `kodecs-opus-harness`, and reporting the latch upstream to
  `xiph/opus` (rejected: keeping strict 1.6.1 bit-exact parity and blocking on
  an upstream `xiph/opus` release).

Implementation notes:

- In `kodecs-opus/src/safe/encoder/mod.rs`, `self.force_mono` is only ever
  written at `mod.rs:676` and never read inside `encode_frame` (the subframe
  loop does not recurse through `encode`), so saving and restoring it would
  leave a permanently false field. Delete `force_mono`, its two dead readers
  (`mod.rs:384` and `mod.rs:455`), and the latch docs at `mod.rs:175-177` and
  `mod.rs:276-279`, keeping only the `prev_channels` handling needed for the
  delayed stereo-to-mono transition (check libopus 1.3.1's
  `encode_multiframe_packet` for exact per-subframe `stream_channels`
  handling during the transition packet).
- Add a regression test in `kodecs-opus` and/or `kodecs-opus-harness` feeding a
  stereo 40 ms / 60 ms Hybrid stream whose bitrate drops into the delayed
  stereo-to-mono range and then rises again, verifying stereo resumes (and
  verifying `reset()` also returns stereo).
- Document this narrow, intentional divergence from C libopus 1.6.1 in
  `kodecs-opus/README.md` and `kodecs-opus-harness` so bit-exact harness tests
  remain strict everywhere else.
- Before posting an upstream issue to `xiph/opus`, read its AI/contribution
  policy and confirm with the maintainer before posting outside
  `kixelated`/`kixel-ai`/`moq-dev`.

## Closes

- [#173](https://github.com/moq-dev/kodecs/issues/173)
