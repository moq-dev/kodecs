# [M] Delete kodecs-rtmp's old sessions

## Goal

`kodecs-rtmp`'s public API is a server and a client that each hand off to the role the
peer asked for. A driver cannot send bytes out of order, lose a message that arrived
before an error, or call something the session's state does not allow. The 0.4 session
types and the chunk, message, and handshake modules are gone from the public API.

## Plan

Mistakes the 0.4 API accepts, each reproduced 2026-12-22:

| A driver that... | gets |
| --- | --- |
| writes two returned packets in the wrong order | wrong timestamps at the peer, and no error. The peer read 120 ms for a packet stamped 140 |
| drops one packet that was not marked droppable | the next message with the wrong length and time |
| reads media and a malformed command in one read | an error, and the media lost. Two reads deliver it |
| receives `connect` and `createStream` in one read | an `_error` sent to a valid client |

The 0.3 typestates ([moq-dev/kodecs#199](https://github.com/moq-dev/kodecs/pull/199))
stop calls in the wrong state, but moq-rtmp's read loop needs one value, so it erases
them again in 358 lines (`rs/moq-rtmp/src/session.rs`).

Decided 2026-12-22 (maintainer, `/quest-plan`): ✅ hand off by role (rejected: one
session type per side with run-time state errors; keeping the typestates). See
[Server](/quest/m2/kodecs-rtmp/server.md).

The children add the new types beside the old. Once both land, build moq-rtmp on them
with an untracked patch, fix what does not fit, then delete the old ones here in one
`!` release.

- Make `chunk_io`, `messages`, and `handshake` private. moq-rtmp's tests build raw
  messages with them. Most of those cases test behavior this crate now owns, so move
  them here, and let the rest use the client role. Keep `amf0` and `time` public.
- Move the benchmarks, fuzz targets, and tests to the new types.
- Write `MIGRATE.md`'s section as an old-to-new table, and rewrite the crate docs and
  `README.md` around the new driver loop.
