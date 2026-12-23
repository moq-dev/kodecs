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
session type per side with run-time state errors; keeping the typestates).
`kodecs_rtmp::server` and `kodecs_rtmp::client` have the shapes.

Both sit beside the old sessions. Build moq-rtmp on them with an untracked patch, fix what
does not fit, then delete the old ones here in one `!` release.

What moq-rtmp's `dial.rs` meets in the client:

- `Client::publish` and `Client::play` name the stream key at the start, so moq-rtmp's
  `Client::connect` can no longer finish `connect` before `publish`, `pull`, or `forward`
  names it. Dial there, and start the RTMP client in those three.
- `Step::Refused` and `Error::Status` already count a failure code sent at a lesser level, so
  its `is_status_failure` goes. `NetStream.Play.Stop` is still its to act on.
- `onMetaData` arrives undecoded as `Message::Data`, as from the server. Read both with its
  `metadata::parse`, and delete `Rates::of` and this crate's `StreamMetadata`.
- `Step::Ready` can come before `NetStream.Play.Start`, from a server that sends data or
  media first. `await_event`'s handling of early descriptions goes.
- Two of its tests ping with `send_ping_request`, which the new types do not have.

Here:

- The new types borrow status and capability helpers from `sessions::client`,
  `sessions::server`, `sessions::capabilities`, and `sessions::connection`. Move those
  out before deleting `sessions`.
- Make `chunk_io`, `messages`, and `handshake` private. moq-rtmp's tests build raw
  messages with them. Most of those cases test behavior this crate now owns, so move
  them here, and let the rest use the client role. Keep `amf0` and `time` public.
- Move the benchmarks, fuzz targets, and tests to the new types.
- Write `MIGRATE.md`'s section as an old-to-new table, and rewrite the crate docs and
  `README.md` around the new driver loop.
