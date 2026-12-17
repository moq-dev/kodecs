# [S] Report why a kodecs-srt connection closed

## Goal

Record and expose a `#[non_exhaustive]` 5-variant `Close` enum (`Shutdown`,
`PeerIdle`, `Local`, `Socket`, `Aborted`) via
`DuplexConnection::close_cause(&self) -> Option<Close>` with `klaw`-verified
compound-close precedence and mocked-`Instant` tests.

Non-goals: adding a method on `Connection` (which holds only completed handshake
settings, not `ConnectionStatus`), or changing `DuplexConnection::is_open` /
`should_close` / `Action::Close` semantics.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#354](https://github.com/moq-dev/kodecs/issues/354)): ✅ expose
`DuplexConnection::close_cause(&self) -> Option<Close>` with a 5-variant
`#[non_exhaustive] pub enum Close` (`Shutdown`, `PeerIdle`, `Local`, `Socket`,
`Aborted`). Only `DuplexConnection` owns `ConnectionStatus` (`Connection` in
`kodecs-srt/src/connection/mod.rs` is only the handshake output), correcting
the issue text. Downstream consumer: `moq-dev/moq`'s
`quest/0.22.x/one-port/srt-demux.md` adopts this after a `kodecs-srt` release
carrying the additive API.

- **Public API (additive)**:
  - Define `#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)] #[non_exhaustive] pub enum Close`
    in `kodecs-srt/src/connection/status.rs` and re-export it from
    `kodecs-srt/src/connection/mod.rs`:
    - `Shutdown`: peer sent a `ControlTypes::Shutdown` control packet
      (`ConnectionStatus::handle_shutdown_packet`).
    - `PeerIdle`: peer stayed silent for `peer_idle_timeout`
      (`DuplexConnection::on_peer_idle_timeout` / `ConnectionStatus::peer_idle`).
    - `Local`: this side ended its data stream (`Input::Data(None)` /
      `ConnectionStatus::on_data_stream_closed`).
    - `Socket`: the driver reported a socket I/O error
      (`Input::Packet(Err(Io(_)))` / `ConnectionStatus::on_socket_closed`).
    - `Aborted`: connection was aborted locally or on a fatal protocol/encryption
      error (`DuplexConnection::abort` on wrong-direction encrypted media and
      `SenderAction::Close` in `SenderContext::on_snd_event`), ensuring no
      closed connection ever reports `close_cause() == None`.
  - Add `pub fn close_cause(&self) -> Option<Close>` on `DuplexConnection`,
    returning `None` while open and not closing, and `Some(cause)` once closing
    begins and after close completes.
- **Avoid `PeerIdle`/`Socket` conflation and define compound precedence**:
  - `ConnectionStatus::peer_idle` currently delegates to
    `self.on_socket_closed(now)` (`kodecs-srt/src/connection/status.rs:112`).
    Factor out a private receiver-drain helper so `peer_idle` records
    `Close::PeerIdle` while `on_socket_closed` records `Close::Socket`.
  - Use monotonic first-cause-wins (`self.cause.get_or_insert(cause)`): once a
    close cause is recorded, later compound events do not overwrite it (for
    example, `Local` followed by `PeerIdle` before flush completes stays
    `Local`, `Shutdown` followed by `PeerIdle` or `Socket` while draining
    stays `Shutdown`, and `Aborted` is reported only when the connection aborts
    before another close cause is active). Document this precedence explicitly
    on `Close` and `DuplexConnection::close_cause`.
- **Model check and unit tests**:
  - Update `kodecs-srt/src/connection/status/model.rs` to model `Aborted`
    (`status.close()`) alongside `CloseData`, `ShutdownPacket`, `CloseSocket`,
    and `PeerIdle`, and verify with `klaw` that:
    - `status.is_closed()` implies `status.close_cause().is_some()`.
    - `status.close_cause().is_some()` iff closing or closed, and never changes
      once set across any transition.
    - Witnesses reach all five `Close` variants (including `PeerIdle` recording
      `PeerIdle` rather than `Socket`, and compound `Local` -> `PeerIdle`
      preserving `Local`).
  - Add mocked-`Instant` unit tests in `kodecs-srt/src/connection/test.rs`
    covering all five causes through `DuplexConnection` (`Shutdown`, `PeerIdle`,
    `Local`, `Socket`, `Aborted`) and compound closes (`Local` then `PeerIdle`,
    `Shutdown` then `PeerIdle`).
  - Run `nix develop --command just ci`.

## Closes

- [#354](https://github.com/moq-dev/kodecs/issues/354)

## Related

- [Hold kodecs-srt's outgoing SHUTDOWN until peer TSBPD plays out the tail](/quest/m1/kodecs-srt-sender-playout-hold.md) - also updates `ConnectionStatus` and `status/model.rs`
