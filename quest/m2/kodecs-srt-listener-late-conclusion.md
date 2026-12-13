# [M] Stop a late SRT conclusion displacing a newer caller

## Goal

A conclusion from a caller process that restarted, arriving late, never takes
`MultiplexListener`'s address from the newer caller it already answered, so a
reordered datagram can't orphan a freshly opened connection.

## Plan

The [listener history model](https://github.com/moq-dev/kodecs/pull/309)
found it in five events: caller A concludes, restarts from the same address as
caller B, B is accepted, then A's delayed conclusion arrives. The listener never
answered A, so it never retired A, and A's cookie is still valid. It replaces
B's open session. B's media then reaches a session with another socket id and is
dropped as unsolicited until B idles out and redials. The listener can't tell
that conclusion from a genuine restart, because both carry valid cookies and
new identities.

`a_late_conclusion_from_an_unanswered_caller_displaces_a_newer_one` in
`kodecs-srt/src/listener/model.rs` pins today's behavior. The fix turns it
into a rule of the `handshakes` model.

## Waiting

- Maintainer: How should `MultiplexListener` stop a late conclusion from an unanswered earlier caller replacing a newer caller's answered session at the same address?
  - Key sessions by caller identity (Recommended) - each caller at an address gets its own session, routed by the listener socket id its packets carry, as libsrt does, and a replaced caller idles out instead of being displaced; `CALLERS_PER_ADDRESS` still bounds memory, but the driver may hold two live connections per address
  - Guard recently heard sessions - keep address-keyed sessions, but a different caller can't replace an answered session whose peer was heard in the last second, so a genuine restart waits up to that long
  - Document the limit - keep the behavior and document it, since it needs a conclusion delayed past a restart and a whole handshake; an orphaned caller redials after its idle timeout
