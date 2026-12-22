# [L] An RTMP server that hands off publishers and players

## Goal

`kodecs_rtmp::Server` takes a client from its first byte to one publish or play
request. Accepting the request gives a `Publisher` that only receives, or a `Player`
that only sends. The session keeps its outgoing bytes in order itself. It lands beside
`ServerSession` without breaking it.

## Plan

```rust
let mut server = Server::new(config, &mut rng);
server.io().read(bytes)?;               // bytes from the socket
server.io().outgoing() -> &[u8]         // write these, then
server.io().sent(n);

match server.poll_request(now)? {
    Some(Request::Publish(publish)) => { let publisher = publish.accept(now)?; }
    Some(Request::Play(play))       => { let player = play.accept(now)?; }
    None => {}                          // read more
}
```

- **`Io`** is shared by every state and moves with it, so partial reads and unsent
  bytes survive a handoff. The driver never holds a packet, so it cannot reorder or
  drop one. `can_be_dropped` goes: moq-rtmp always passes `false`. `Io` includes the
  handshake.
- **Input is bounded.** `read` returns an error if the driver has not polled the last
  input or lets unsent replies pile up, and `wants_read` says when it may read. A peer
  that sends requests and never reads the answers then stalls instead of growing
  memory.
- **The server answers `connect` itself**, with the properties in its config, and
  carries on with the same input. moq-rtmp accepts every connect and decides at
  publish or play. A `Request` exposes the app name exactly as sent, the stream key,
  `tcUrl`, the client's codecs, and the play options.
- **A waiting request keeps reading**, so a client that withdraws it is reported while
  the driver decides. `accept` then fails with that reason.
- **`Publisher::poll_message(now)`** returns video, audio, data, or the end, with no
  names repeated on each message. **`Player`** has `send_video`, `send_audio`,
  `send_data`, and `finish`. `reject` and `finish` consume the value and return the
  `Io`, so the last bytes can still be written.
- **Errors keep their place.** Messages decoded before a malformed one come out first,
  then the error, which is final. The result is the same however the bytes were split
  into reads: property-test that.
- Time stays the elapsed `Duration` the driver passes. The handshake draws from the
  driver's RNG, where it seeds its own today.

Compare against the old session with a property test: the same client bytes give the
same replies and messages, apart from the differences above. Report the receive
benchmark for both.

## Related

- [Drop repeated names](/quest/m2/kodecs-rtmp-events.md) - the same fix for the current sessions, sooner
