# [S] Tolerate undecodable RTMP data messages in ServerSession and ClientSession

## Goal

`ServerSession` and `ClientSession` handle RTMP data messages (types 15 and 18)
that `kodecs-rtmp`'s AMF0 decoder cannot parse without terminating the session,
so encoders sending unsupported AMF0 markers (such as Date or LongString) or
AMF3 script data do not kill a healthy publish or playback. Non-goals: relaxing
AMF0 validation on command messages (types 17 and 20) or adding new AMF0/AMF3
value decoders to `amf0::Values::decode`.

## Plan

Culprit PR: [#37](https://github.com/moq-dev/kodecs/pull/37) (switched
`ServerSession` to emit raw script-data bytes in `ServerSessionEvent::DataReceived`
for byte-identical relay while leaving `payload.amf0()?` validation ahead of it
in `ServerSession::handle_message`).

Settled decisions (2026-12-06, `/quest-import` of
[#193](https://github.com/moq-dev/kodecs/issues/193)):

- ✅ Pass type-18 payloads verbatim to `ServerSessionEvent::DataReceived` without
  AMF0 validation, and emit `ServerSessionEvent::UnhandleableAmf0Data {}` for
  undecodable type-15 payloads (rejected: emitting `UnhandleableAmf0Data` on
  decode failure for both type-18 and type-15; carrying message type/encoding
  on `DataReceived` and `ClientSession::publish_data` as a breaking 0.3 API
  change). This keeps `DataReceived` non-breaking, lets forwarders such as
  `moq-rtmp` relay type-18 script data containing unsupported AMF0 markers
  unchanged without wasted parse work, and prevents AMF3 bytes from type-15
  being re-tagged as type-18 by `ClientSession::publish_data`.
- ✅ Also emit `ClientSessionEvent::UnhandleableAmf0Data {}` on undecodable
  type-15/18 data messages in `ClientSession` (rejected: `ServerSession` only).
  Fixes the same `UnknownMarker` session-termination bug symmetrically on
  playback.

Implementation notes:

- Keep `MessagePayload::amf0()` unchanged for callers using the low-level
  `messages` API and the `amf0` fuzz target.
- In `ServerSession::handle_message` (`kodecs-rtmp/src/sessions/server/mod.rs`),
  handle `type_id == 18` directly via `handle_amf0_data(&payload)` before
  calling `payload.amf0()`, so publishing-stream type-18 data messages emit
  `DataReceived` with raw `payload.data` (and non-publishing streams still emit
  `UnhandleableAmf0Data {}`).
- For `type_id == 15` in `ServerSession::handle_message`, preserve existing
  behavior when `payload.amf0()` succeeds (type-15 carrying AMF0), and emit
  `ServerSessionEvent::UnhandleableAmf0Data {}` when `payload.amf0()` fails
  instead of returning `Err`.
- In `ClientSession::handle_message` (`kodecs-rtmp/src/sessions/client/mod.rs`),
  when `type_id` is 15 or 18 and `payload.amf0()` fails, emit
  `ClientSessionEvent::UnhandleableAmf0Data {}` instead of returning `Err`;
  command messages (types 17 and 20) still fail on invalid AMF0.
- Update rustdoc on `ServerSessionEvent::DataReceived`,
  `ServerSessionEvent::UnhandleableAmf0Data`,
  `ClientSessionEvent::UnhandleableAmf0Data`, and `kodecs-rtmp/src/lib.rs` to
  match (removing the "already validated as AMF0" guarantee on `DataReceived`).
- Add unit tests for both `ServerSession` and `ClientSession` covering type-18
  data with unsupported AMF0 markers (Date `0x0B`, LongString `0x0C`) and
  malformed bytes, type-15 AMF3/undecodable data, continued media/command
  handling afterward, and continued rejection of undecodable commands (types 17
  and 20).

## Closes

- [#193](https://github.com/moq-dev/kodecs/issues/193)
