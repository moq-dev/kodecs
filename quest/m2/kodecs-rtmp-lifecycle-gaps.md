# [S] Close kodecs-rtmp's client/server lifecycle gaps

## Goal

A real `kodecs-rtmp` client and server that finish talking agree on whether a
stream is live. `kodecs-rtmp/tests/history/pair.rs` found two histories where
they do not and currently allows each as a named gap. Close both, then delete
the `withdrew` and `finished` exemptions from that model's `LifecyclesAgree`
rule so it checks them.

## Plan

- Withdrawn request: a client that stops a stream before the server answers its
  `publish` or `play` sends `deleteStream`. A server in `PublishRequested` or
  `PlayRequested` answers `_error "stream has not started"` and stays there
  (deliberate since moq-dev/moq@a761118), so its application may still accept
  and then publish to or play for a client already back in `Connected`. Witness:
  `[Connect, ToServer, Accept, ToClient, Publish, ToServer, ToClient, Stop, ToServer, ToClient]`.
- Finished playback: `ServerSession::finish_playing` sends
  `NetStream.Play.Complete` and moves to `Completed`, but the client raises
  `UnhandleableOnStatusCode` and stays `Playing`. Witness:
  `[Connect, ToServer, Accept, ToClient, Play, ToServer, ToClient, ToServer, Accept, Finish, ToClient]`.

## Waiting

- Maintainer: When a client closes or deletes stream 1 while the server waits for its application to answer the publish or play, what should the server do?
  - End the request (Recommended) - move to `Completed` and raise `PublishStreamFinished` or `PlayStreamFinished`, as closing a live stream does, so no application can accept a withdrawn request
  - Keep `_error` and document it - the application must notice the client left on its own, and the model keeps the exemption
  - Add a `StreamRequestWithdrawn` event - clearer to applications, but a new variant on the exhaustive `ServerSessionEvent` is a breaking release
- Maintainer: When a playing client receives `NetStream.Play.Complete`, what should it do?
  - Delete the stream and return to `Connected` (Recommended) - mirrors a refused play, raising a new `PlaybackFinished` event; a new variant on the exhaustive `ClientSessionEvent` is a breaking release
  - Keep raising `UnhandleableOnStatusCode` and document it - no API change; applications call `stop_playback` themselves, and the model keeps the exemption

## Related

- [klaw RTMP history PR](https://github.com/moq-dev/kodecs/pull/308) - the model that found both gaps
