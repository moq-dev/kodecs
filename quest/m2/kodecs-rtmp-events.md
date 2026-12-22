# [S] Drop repeated names and rounding from RTMP events

## Goal

`kodecs-rtmp`'s per-message server events (audio, video, data) no longer carry
`app_name` and `stream_key`, so receiving a message allocates neither. The events
that open and close a stream still carry both. `StreamMetadata` holds the frame rate and
bitrates as the server sent them.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): ✅ plan the API gaps found
in SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

Each event in `sessions/server/events.rs` clones both strings for every message,
and moq-rtmp ignores them. A server session publishes one stream, and
`PublishStreamRequested` already names it. Check the client session's events for
the same pattern.

`StreamMetadata` rounds rates to whole kilobits and the frame rate to an `f32`
([#436](https://github.com/moq-dev/kodecs/issues/436)). Make all three `Option<f64>`,
unvalidated.

Both break the public API, so they land together with a `!` title, ahead of the
[role redesign](/quest/m2/kodecs-rtmp/README.md). A moq-dev/moq quest waits on the
first, and the new types reuse the second.

Report the change on the crate's receive benchmark.

## Closes

- [#436](https://github.com/moq-dev/kodecs/issues/436)
