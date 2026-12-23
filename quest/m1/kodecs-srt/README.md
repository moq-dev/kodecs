# [M] Delete kodecs-srt's old API

## Goal

`kodecs-srt`'s public API is one `Connection` and one `Listener`, and a driver can
neither lose packets nor panic the crate by calling them in the wrong order. The
`caller`, `listener::MultiplexListener`, `connection::DuplexConnection`, `packet`,
`settings`, and `options` API they replace is gone. Nothing on the wire changes.

## Plan

Mistakes the 0.6 API accepts, each reproduced or read in source 2026-12-22:

| A driver that... | gets |
| --- | --- |
| forgets to report an `OpenConnection` action as done | every later packet for that connection dropped, with no error |
| sets `settings.max_payload_size` to zero after the handshake | a panic in `sender/encapsulate.rs` |
| sends on a connection negotiated to receive only | a protocol abort |
| dials without its own retry and timeout loop | a call that never gives up |
| needs to end a connection now | only `on_peer_idle_timeout`, which blames the peer |

Decided 2026-12-22 (maintainer, `/quest-plan`):

- ✅ A `Listener` and a `Connection` (rejected: one `Endpoint` for both roles as in
  moq-dev/moq's `kuic`, since moq-srt gives each outgoing call its own socket;
  patching the current API).
- ✅ Options shrink to what a driver needs (rejected: only what moq-srt sets; all
  of them, flattened).

`Connection` and `Listener` landed beside the old API, sharing its code, so fixes reach
both. Build moq-srt on them with an untracked patch, fix what does not fit, then delete
the old API here in one `!` release. That makes one migration for moq-srt instead of
several.

- Move the tests, fuzz targets, klaw models, `examples/`, and `tests/interop.rs` to
  the new API. `connection/test.rs` and `listener/test.rs` hold most call sites.
- `conn/parity.rs` and `listener/accept/parity.rs` compare the two APIs, so they go with
  the old one, as do the old halves of `benches/connection.rs`, `listener/model.rs`, and the
  `srt_listener` fuzz target, and the `DuplexConnection` layer that only drivers of the old
  API use. `conn/model.rs` and `conn/test.rs` use the `Peer` in `conn/parity.rs`, so it moves
  to them.
- `Listener` drives `MultiplexListener` underneath: fold the two together, which leaves
  `Action`, `Input`, the statistics timer, and `ResponseDelay::Preparing` without a use.
- `Config` has no key refresh interval, so give the tests of our own rotation a crate-private
  way to set one.
- `settings::KeySettings` becomes `Encryption`, `OptionsError` shrinks to what building a
  `Passphrase` or `KeySize` can return, and `Connection`'s `aborted` flag moves into the
  close cause.
- Delete a test only when the new types make its mistake impossible to write, and
  list those in the PR.
- Keep `Instant`, `access`, and `statistics`' types public. Time and randomness
  still come from the driver.
- Rewrite `MIGRATE.md`'s newest section as an old-to-new table, and the crate docs
  and `README.md` around the new driver loop.
