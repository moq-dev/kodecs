# [L] One kodecs-srt Connection, from dial to close

## Goal

`kodecs_srt::Connection` dials, connects, carries data, and closes as one type. A
driver feeds it datagrams and the time, sends what it returns, and sleeps until the
instant it names. Handshake retries, the connect timeout, and the drain are the
connection's own work. It lands beside `DuplexConnection` without breaking it.

## Plan

Follow the shape of moq-dev/moq's sans-io `kuic-proto`: `handle`, `handle_timeout`,
`poll_transmit`, `poll_event`, `poll_timeout`.

```rust
let mut conn = Connection::dial(now, Dial { remote, local, stream_id, encryption }, &config, &mut rng)?;

conn.handle(now, Received::new(remote, local, bytes));
conn.handle_timeout(now);
conn.poll_transmit(now, budget, max_datagrams, &mut buf) -> Option<Transmit>
conn.poll_event() -> Option<Event>            // Connected(Negotiated), Closed(Reason)
conn.poll_recv(now) -> Option<(Instant, Bytes)>
conn.poll_timeout() -> Option<Instant>

conn.send(now, at, bytes) -> Result<(), SendError>
conn.close(now); conn.abort(now); conn.disconnect(now);
conn.stats(now) -> SocketStatistics
```

The shapes above are the target. Names may change where the code argues for it.

Behavior to settle in types:

- **Dial**: owns the 100 ms handshake repeat and the 3 s timeout that moq-srt writes
  by hand (`handshake` in `rs/moq-srt/src/srt.rs`). A refusal, a timeout, and a
  handshake failure are separate `Closed` reasons.
- **`Received`** is opaque and parsed once, so the listener can route a datagram
  without parsing it twice. It carries the local address, and `Transmit` returns the
  one to send from: moq-srt tracks it by hand to share a port with QUIC.
- **`send`** fails while connecting, after a close, and in a direction the handshake
  did not negotiate, where today it aborts the connection. A full send buffer still
  evicts its oldest packets, as live mode does.
- **`poll_transmit`** joins equal-sized datagrams for one address into one buffer
  with a `segment_size`, so a driver can use GSO. The pacer still decides what is
  ready: [moq-dev/kodecs#448](https://github.com/moq-dev/kodecs/issues/448) covers
  how few that is. `budget` caps the payload bytes of retransmissions in the call,
  replacing the closure `next_packet_with` takes for moq-srt's rate cap
  ([moq-dev/moq#13132](https://github.com/moq-dev/moq/pull/13132)), and `Transmit`
  says how many it used. A skipped repair is offered again.
- **`poll_timeout`** takes no "has room" flag. A payload whose time has come wakes
  the driver once; while the driver leaves it unread it wakes nothing.
- **Ending**: `close` flushes and drains. `abort` sends a shutdown at once and is
  recorded as a local abort. `disconnect` is for a dead socket: it sends nothing and
  still releases what arrived, as `Close::Socket` does today. All three are safe to
  repeat. Cover them in the klaw shutdown model.
- **`Negotiated`** is read-only, so nothing the handshake settled can change under
  the state machine.

`Config` is flat and validated when built. Decided 2026-12-22 (maintainer): ✅ keep
`latency`, `peer_latency`, `idle_timeout`, `max_payload` (1 to 1,456), and
`buffer` in bytes, with encryption passed per connection. The rest become libsrt's
defaults as the crate uses them now: MSS 1,500, a flow window of 25,600 packets,
unlimited bandwidth, too-late drop on, and key refresh every 2^24 packets announced
2^12 ahead. Statistics are read when asked for instead of on a timer.

Build it over the existing `protocol` modules, sharing them with `DuplexConnection`
rather than copying them. Check it against the old path with a property test: the
same inputs and times give the same datagrams, payloads, and close cause, apart from
the differences above. Run `just interop` in both directions.

Add the benchmarks of [#439](https://github.com/moq-dev/kodecs/issues/439) over
both paths, so the new one is measured against the old before that goes.

## Closes

- [#439](https://github.com/moq-dev/kodecs/issues/439)

## Related

- [Listener](/quest/m1/kodecs-srt/listener.md) - hands out these connections
- [#435](https://github.com/moq-dev/kodecs/issues/435) - resending to a vanished peer, unchanged here
