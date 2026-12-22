# [S] Drop repeated names from RTMP media events

## Goal

`kodecs-rtmp`'s per-message server events (audio, video, data) no longer carry
`app_name` and `stream_key`, so receiving a message allocates neither. The events
that open and close a stream still carry both.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): ✅ plan the API gaps found
in SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

Each event in `sessions/server/events.rs` clones both strings for every message,
and moq-rtmp ignores them. A server session publishes one stream, and
`PublishStreamRequested` already names it. Check the client session's events for
the same pattern. This breaks the public API, so it lands with a `!` title.

Report the change on the crate's receive benchmark.
