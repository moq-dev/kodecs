# [L] An RTMP client that hands off by role

## Goal

`kodecs_rtmp::Client` connects to a server and becomes a publisher that only sends or a
player that only receives, with the same `Io` and rules as the server. It lands beside
`ClientSession` without breaking it.

## Plan

moq-rtmp's `dial.rs` is the consumer. It pushes to and pulls from other RTMP servers.

- `Client::publish(config, app, key, ..)` and `Client::play(..)` name the goal at the
  start, so the client runs connect, `createStream`, and the request by itself. The
  driver reads and writes `Io` and waits for the role or a typed refusal: which step
  the server refused, with its status code and description.
- The publishing role has `send_video`, `send_audio`, `send_data`, and `finish`, which
  unpublishes. The playing role's `poll_message` returns video, audio, metadata, data,
  status codes it does not handle (such as `NetStream.Play.Stop`), and the end.

Test the client against this crate's server in both roles, over every split of the
bytes into reads, and against the servers the existing interop tests use.

## Required

- [Server](/quest/m2/kodecs-rtmp/server.md) - builds the shared `Io`

## Related

- [Exact metadata](/quest/m2/kodecs-rtmp-events.md) - makes `StreamMetadata` hold what the server sent
