# [S] Report why kodecs-srt's listener rejected a caller

## Goal

A listener driver can read the reject reason (for example `UNSECURE` or
`BADSECRET`) from `listener::Action::RejectConnection` directly, so
moq-dev/moq's `moq-srt` can delete its workaround that re-serializes the refusal
and reads the handshake type at byte 36 (`rs/moq-srt/src/srt.rs`, `refusal`,
from [moq-dev/moq#10185](https://github.com/moq-dev/moq/pull/10185)).
Breaking `kodecs-srt` release.

## Plan

The listener already computes the reason and drops it:
`ListenPacketOutcome::Reject` and `AccessControlOutcome::Reject` in
`kodecs-srt/src/protocol/pending_connection/listen.rs` carry a
`ConnectionReject` marked `allow(dead_code)`. Also, the action's
`Option<(Packet, SocketAddr)>` is never `None`: `SessionState::Rejecting` is
only ever built with `Some`.

Settled (2026-12-07, `/quest-import` of
[#211](https://github.com/moq-dev/kodecs/issues/211)):

- ✅ Change the variant to `RejectConnection(SessionId, RejectReason, (Packet, SocketAddr))`,
  dropping the dead `Option` (rejected: an accessor on the handshake packet,
  which leaves drivers parsing control packets).

Thread the `RejectReason` through `SessionState::Rejecting` so repeated
`RejectConnection` actions carry it too, delete the `allow(dead_code)`
attributes, and update `kodecs-srt/src/fuzz.rs` and the listener tests to
assert the reason (`UNSECURE` for keys sent to a listener without a
passphrase). After release, file an issue on moq-dev/moq to drop `refusal()`
on its next `kodecs-srt` bump, unless one already exists.

## Closes

- [#211](https://github.com/moq-dev/kodecs/issues/211)
