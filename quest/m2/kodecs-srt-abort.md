# [S] Let an SRT caller abort a connection

## Goal

`kodecs-srt` has a public `abort` that ends a connection at once, tells the peer,
and records an abort as the close cause. `on_peer_idle_timeout` is private.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): ✅ plan the API gaps found
in SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

moq-srt's `Task::abort` calls `on_peer_idle_timeout` (`rs/moq-srt/src/srt.rs`)
because nothing else ends a connection immediately, so its logs blame an idle peer
for a local abort. Extend the existing private `DuplexConnection` abort and its
close cause rather than adding a second path. Cover it in the klaw shutdown model.
This breaks the public API, so it lands with a `!` title.
