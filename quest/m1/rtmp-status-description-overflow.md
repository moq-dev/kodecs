# [XS] Use fixed AMF0 status descriptions in kodecs-rtmp server accept and finish

## Goal

`kodecs-rtmp`'s `Publish::accept`, `Play::accept`, and `Player::finish` use
fixed short AMF0 status descriptions instead of interpolating `stream_key`, so
valid 65,535-byte ASCII stream keys never fail with
`Error::Amf0(Amf0SerializationError::NormalStringTooLong)` and credential-like
stream keys are not echoed back in status strings.

Non-goals: changing `NetConnection.Connect.Success` (already fixed in
[#597](https://github.com/moq-dev/kodecs/pull/597) at
`kodecs-rtmp/src/server/session.rs:216`); changing RTMP public API signatures
or AMF0 serialization limits.

## Plan

Imported from [#608](https://github.com/moq-dev/kodecs/issues/608) (follow-up
to [#597](https://github.com/moq-dev/kodecs/pull/597)).

Decided 2026-12-26 (`/quest-import` triage of
[#608](https://github.com/moq-dev/kodecs/issues/608)):

- ✅ Replace all three interpolated status descriptions with fixed strings
  matching `#597`'s `connect` fix and drop the unused `Player.stream_key` field
  (rejected: truncating `stream_key` inside the description, which still echoes
  credential-like keys and adds UTF-8 boundary logic).

Implementation:

1. **Replace interpolated descriptions in `kodecs-rtmp/src/server.rs`**:
   - `Publish::accept` (`kodecs-rtmp/src/server.rs:254-256`): replace
     `format!("Successfully started publishing on stream key {}", self.stream_key)`
     with a short fixed description (e.g. `"Publishing started."`).
   - `Play::accept` (`kodecs-rtmp/src/server.rs:344-345`): replace
     `format!("Successfully started playback on stream key {}", self.stream_key)`
     with a short fixed description (e.g. `"Playback started."`).
   - `Player::finish` (`kodecs-rtmp/src/server.rs:497-500`): replace
     `format!("Stream playback is completed for {}", self.stream_key)` with a
     short fixed description (e.g. `"Playback completed."`).
   - Remove the private `stream_key: String` field from `Player`
     (`kodecs-rtmp/src/server.rs:364,444`), which is no longer read once
     `Player::finish` uses a fixed string.
2. **Update and add tests (`kodecs-rtmp/src/server/test.rs`)**:
   - Update the expected `onStatus` description assertions at
     `kodecs-rtmp/src/server/test.rs:761-771`.
   - Add regression tests exercising `Publish::accept`, `Play::accept`, and
     `Player::finish` with a maximum-length 65,535-byte ASCII stream key,
     confirming all three succeed without `NormalStringTooLong`.
   - Run `nix develop --command just ci` (and `just interop` if FFmpeg is
     available on the host).

## Closes

- [#608](https://github.com/moq-dev/kodecs/issues/608)

## Related

- [PR #597](https://github.com/moq-dev/kodecs/pull/597) - fixed the matching `connect.app` description overflow at `kodecs-rtmp/src/server/session.rs:216`
- [Port kodecs-rtmp wire layer and session state machines to native Rattle](/quest/m2/rattle-port/kodecs-rtmp.md) - preserve fixed status descriptions when porting `server.rs`
