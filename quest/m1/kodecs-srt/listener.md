# [L] A kodecs-srt Listener that hands out connections

## Goal

`kodecs_srt::Listener` turns datagrams into callers to accept and packets for open
connections, and answers handshakes itself. A driver reports nothing back to it, so
forgetting a step cannot leave a connection deaf. It lands beside
`MultiplexListener` without breaking it.

## Plan

```rust
match listener.handle(now, received) {
    Some(Event::Incoming(incoming)) => {
        let (id, conn) = listener.accept(now, incoming, encryption)?;
    }
    Some(Event::Connection(id, received)) => conns[id].handle(now, received),
    None => {}
}
listener.reject(incoming, reason);
listener.ignore(incoming);
listener.remove(id);
listener.poll_transmit(..); listener.handle_timeout(now); listener.poll_timeout();
```

- **`Incoming`** is a `#[must_use]` token that `accept`, `reject`, or `ignore`
  consumes, so a caller is answered at most once. It exposes `remote`, `stream_id`,
  and `key_size`: the size inside the caller's key material, or `None` without keys
  ([#432](https://github.com/moq-dev/kodecs/issues/432)).
- `ignore` forgets the caller, so its next handshake asks again. moq-srt does this
  when its accept queue is full.
- The listener remembers a waiting caller, so repeats of its handshake yield no
  second token. That memory stays bounded as it is today, and a token dropped or
  held past the handshake timeout expires. Accepting it then fails with a typed
  error, as does encryption that does not match, which also refuses the caller.
- **`accept`** returns a connection whose first transmit is the handshake response.
  The driver can route the caller's address before anything is sent, which moq-srt
  needs on a port shared with QUIC, and data cannot leave ahead of the response. The
  connection repeats the response when the caller repeats its request, as
  `Handshake::Listener` does already.
- `remove` is how a driver says a connection is over. Packets for an unknown
  connection are counted and dropped.

Keep the stateless cookies, the refusal of file mode and rendezvous before access
control, and the limits on remembered refusals. Run the klaw listener model, the
hostile-input fuzz target, and `just interop` against the new type.

## Required

- [Connection](/quest/m1/kodecs-srt/connection.md) - the type `accept` returns, and `Received`

## Closes

- [#432](https://github.com/moq-dev/kodecs/issues/432)
