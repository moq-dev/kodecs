# Migrating kodecs-srt

## kodecs-srt 0.7 -> 0.8

`Connection::dial` and `Listener::new` now take a `seed: [u8; 32]` as their last
argument. You can use any cryptographically secure random number generator.
**Draw 32 fresh bytes for every call**, even when creating both ends in one process.
Reusing a seed with encryption can repeat the AES-CTR keystream. Reusing a listener
seed also repeats the key used to generate SYN cookies.

```rust
let listener = Listener::new(now, &config, rand::random());
let caller = Connection::dial(now, dial, &config, rand::random());
```

To replay a deterministic test from 0.7, call `rng.fill_bytes(&mut seed)` on a
`[0u8; 32]` buffer before each constructor. This consumes the same bytes as 0.7.

`StreamIdError`, `Unsupported`, and `access::StandardAccessControlEntry` are now
`#[non_exhaustive]`. Add a wildcard arm to exhaustive matches.

## kodecs-srt 0.6 -> 0.7

A driver now has one `Connection`, dialed or accepted, and one `Listener`. The API they replace is
gone. 0.6.4 has both, so you can move there first. After that, 0.7 changes only the last three bullets
under Options. Nothing on the wire changes.

Drive each connection the same way. After any input, call `poll_transmit`, `poll_recv`, and
`poll_event` until each returns `None`, then wait for a datagram or for `poll_timeout`, which goes to
`handle_timeout`. The docs of `Connection` and `Listener` each show a whole driver.

### Dialing

| 0.6 | 0.7 |
| --- | --- |
| `caller::Connect::new`, `start`, `retransmit`, `handle_packet`, and your own retry timer and timeout | `Connection::dial(now, dial, &config, rng)`, which repeats itself every 100 ms and gives up after 3 s |
| `ConclusionStep::Connected(connection)`, then `DuplexConnection::new(connection)` | `Event::Connected(negotiated)` from `poll_event`, on the same `Connection` |
| `ConclusionStep::Rejected` | `Event::Closed(Reason::Refused(reason))` |
| `ConnectError`, `ConclusionError`, `ConnectionReject` | `Event::Closed(Reason::Handshake(error))` |
| Your own timeout | `Event::Closed(Reason::Timeout)` |

Ignore a socket error while dialing, such as the `ConnectionReset` Windows reports for a port not
open yet: the call repeats itself. Once connected, `disconnect` a connection whose socket failed.

### Listening

| 0.6 | 0.7 |
| --- | --- |
| `MultiplexListener::new(now, local, settings, rng)` | `Listener::new(now, &config, rng)`, with encryption chosen for each caller in `accept` |
| `handle_input(now, Input::Packet(..))` | `handle(now, Received::new(remote, local, datagram))` |
| `Action::SendPacket`, `Action::RejectConnection` | `poll_transmit` |
| `Action::RequestAccess(id, request)` | `ListenerEvent::Incoming(incoming)` |
| `Action::DelegatePacket(id, packet)` | `ListenerEvent::Connection(id, received)`, for that connection's `handle` |
| `AccessControlResponse::Accepted(settings)` | `accept(now, incoming, encryption)`, which returns the `ConnectionId` and `Connection` |
| `Action::OpenConnection`, whose response the driver sends | Nothing: the connection sends its own response first, and `abort` before that refuses the caller |
| `AccessControlResponse::Rejected(reason)` | `reject(incoming, reason)` |
| `Input::Failure(ResultOf::RequestAccess(id))` | `ignore(incoming)` |
| `Input::Success(ResultOf::DropConnection(id))` | `remove(id)` |
| `Input::Timer`, `next_timer` | `handle_timeout`, `poll_timeout` |
| `Action::UpdateStatistics` | `stats()` |

- Call `accept`, `reject`, or `ignore` whenever you have decided. Dropping an `Incoming` tells the
  caller nothing, so `reject` one you give up on.
- A caller waits for its answer for the idle timeout, 5 s by default. `accept` then returns
  `AcceptError::Expired`, and a caller that still asks gets a new `Incoming`.
- If you set one passphrase in the listener's options, now pass it to every `accept`. `None` used to
  fall back to it, and now accepts plaintext callers and refuses the rest.
- `accept` returns `AcceptError::Refused` for encryption that does not match the caller's.

### Carrying media

| 0.6 `DuplexConnection` | 0.7 `Connection` |
| --- | --- |
| `handle_input(now, Input::Data(Some((at, payload))))`, `handle_data_input` | `send(now, at, payload)`, which says why it takes nothing |
| `Input::Data(None)` | `close(now)` |
| `handle_packet_input(now, packet)` | `handle(now, Received::new(..))` |
| `next_packet`, `next_packet_with`, `Packet::serialize` | `poll_transmit(now, budget, max_datagrams, &mut buf)`. `budget` caps the bytes of repairs, `u64::MAX` for no cap, and `Transmit::retransmitted` says how many it used. |
| `next_data`, `Action::ReleaseData` | `poll_recv(now)` |
| `check_timers`, `should_close`, `on_peer_idle_timeout` | `handle_timeout(now)` |
| `next_timer`, `Action::WaitForData` | `poll_timeout()` |
| `is_open`, `close_cause`, `Close` | `Event::Closed(reason)`, once and last |
| `Close::Socket` | `disconnect(now)`, then `Reason::Socket` |
| `settings()` | `Negotiated`, from `Event::Connected` |
| `statistics`, `update_statistics`, `should_update_statistics` | `stats(now)`, whenever you want them |

After `close`, the peer has twice its latency to take what was sent. What it sent us is dropped if it
stays unread for twice our latency more, so keep calling `poll_recv` until `Event::Closed`.

### Options

| 0.6 | 0.7 |
| --- | --- |
| `SocketOptions`, `ConnInitSettings::try_from(options)` | `Config::default()` and its setters, each of which returns a `ConfigError` for a value it can't take |
| `Receiver::latency`, `Sender::peer_latency` | `with_latency`, `with_peer_latency` |
| `Session::peer_idle_timeout` | `with_idle_timeout` |
| `Sender::max_payload_size` | `with_max_payload`, in bytes |
| `Receiver::buffer_size`, `Sender::buffer_size` | `with_buffer`, in bytes for each direction |
| `settings::KeySettings`, `options::Encryption` | `Encryption`, passed to `dial` or `accept`, or `None` for plaintext |
| `options::*`, `caller::Unsupported` | The same names at the crate root |

- These always use libsrt's defaults: the packet size, flow window, bandwidth limit, too-late packet
  drop, and key refresh schedule.
- `OptionsError` keeps only what `Passphrase` and `KeySize` return. It and `ListenerStatistics` are now
  `#[non_exhaustive]`.
- `ListenerStatistics::rx_io_errors` is gone. Count your socket's own errors.
- The `caller`, `connection`, `listener`, `options`, `packet`, and `settings` modules are gone, and no
  packet type replaces `Packet`: `Received` and `Transmit` carry bytes.

## kodecs-srt 0.5 -> 0.6

Encrypted listeners now treat `KeySettings.key_size` and `options::Encryption.key_size`
as the minimum AES key length. Shorter keys are refused with `CoreRejectReason::Unsecure`
(1011). If you previously set a size but want to keep accepting any supported key length,
use `KeySize::Unspecified` on the listener. Callers still default to AES-128.

## kodecs-srt 0.4 -> 0.5

- Pass an RNG as the last argument of `MultiplexListener::new` and `Connect::new`:
  `&mut rand::rng()` in production, or a seeded `StdRng` to replay a session. They draw
  socket ids, sequence numbers, cookie keys, and encryption keys from it.
- `next_timer` no longer wakes a quiet connection every NAK period. A driver that slept
  until it and acted on what was due needs no change; one that relied on the periodic
  wakeups for its own work must schedule that itself.
- Match `OptionsError::SendBufferMin` if you match `OptionsError` exhaustively, and keep
  `sender.buffer_size` at 46592 bytes or more.
- Match `Action::RejectConnection(id, reason, (packet, to))`: send `packet` without
  unwrapping an `Option`, and read why the caller was refused from `reason` instead of
  parsing the refusal's handshake type.
- Remove match arms for `OptionsError::{LocalPortRequiredToListen, MismatchedAddressFamilies,
  InvalidRemoteAddress, InvalidLocalAddress, InvalidStreamId}` and
  `PacketParseError::BadFilter`; nothing returned them. The first four were socket-address
  checks, and the driver owns the socket addresses now. A handshake filter extension is
  still refused as `CoreRejectReason::Filter`, and a standalone one with
  `UnsupportedSrtExtensionType`.
- Pass the current time to `Connect<ConclusionWait>::retransmit(now)`, the same clock you
  pass to `handle_packet`. `Connect<InductionWait>::retransmit()` is unchanged.

## kodecs-srt 0.3 -> 0.4

`caller::Connect` is `Connect<S>`. The handshake moves through `Configured`
(what `Connect::new` returns), `InductionWait`, and `ConclusionWait`, and each
step consumes the handshake. `ConnectionResult` and `handle_tick` are gone.

| 0.3 | 0.4 |
| --- | --- |
| First `handle_tick()` | `start()`, which returns `(Connect<InductionWait>, (Packet, SocketAddr))`; send the packet |
| Later `handle_tick()` on a retransmit timer | `retransmit()` on the `InductionWait` or `ConclusionWait` handshake |
| `handle_packet(packet, now)` returning `ConnectionResult` | `handle_packet(packet, now)` returning `caller::InductionStep` or `caller::ConclusionStep`, depending on the state |

Match the step and keep the handshake it hands back:

- `InductionStep::Concluding(next, packet)`: send `packet` and continue with
  `next`, which is in `ConclusionWait`.
- `ConclusionStep::Connected(connection)`: the handshake is done.
- `ConclusionStep::Rejected(reject)` replaces `ConnectionResult::Reject`.
- `Pending(next)` replaces `NoAction`, and `NotHandled(next, error)` hands
  back the handshake with the error.
- `Failure(error)` ends the handshake.

`ConnectError::{ExpectedHsReq, ExpectedNoExtFlags, ExpectedAccessControlResponse}`
are gone; remove match arms for them.

## kodecs-srt 0.2 -> 0.3

0.3 removes options `kodecs-srt` never read and statistics it never populated. SRT wire
behavior is unchanged.

### Removed options

- `options::Connect` and `SocketOptions::connect` are gone. Bind the socket, time out the
  connect, and set linger, IP TTL, and UDP buffer sizes in your driver, which owns the
  socket. With them go `OptionsError::{InvalidIpTtl, UdpReceiveBufferTooLarge,
  UdpSenderBufferTooLarge}`, so UDP buffers larger than the flow window no longer fail
  validation.
- `options::Receiver::{reorder_tolerance_max, drift_tracer}` and
  `options::Sender::intensive_retransmission` are gone; drop them from struct literals.

### Removed statistics

These fields were always zero; delete reads of them:

- `SocketStatistics::{rx_clock_drift_mean, rx_clock_drift_stddev, tx_buffer_time,
  tx_unique_bytes, tx_retransmit_bytes, tx_snd_period, tx_flow_window,
  tx_unacknowledged_data, tx_average_rtt, rx_average_rtt, tx_bandwidth, rx_bandwidth,
  tx_buffer_available_bytes, rx_buffer_available_bytes, rx_acknowledged_data,
  rx_acknowledged_bytes, rx_belated_time}`
- `ListenerStatistics::{rx_bytes, tx_bytes, delegated_bytes, cx_accepted}`

### Calls that changed

- `caller::Connect::handle_tick(now)` is `handle_tick()`.

## kodecs-srt 0.1 -> 0.2

### Moved paths

| 0.1 | 0.2 |
| --- | --- |
| `protocol::pending_connection::connect::Connect` | `caller::Connect` |
| `protocol::pending_connection::{ConnectionResult, ConnectionReject, ConnectError, ConclusionError}` | `caller::{ConnectionResult, ConnectionReject, ConnectError, ConclusionError}` |
| `packet::Unsupported` | `caller::Unsupported` |
| `protocol::pending_connection::{AccessControlRequest, AccessControlResponse}` | `listener::{AccessControlRequest, AccessControlResponse}` |
| `packet::{RejectReason, CoreRejectReason, ServerRejectReason}` | `access::{RejectReason, CoreRejectReason, ServerRejectReason}` |
| `settings::{KeySize, MediaDirection, Passphrase}` | `options::{KeySize, MediaDirection, Passphrase}` |
| `settings::SocketId` | `packet::SocketId` |

### Calls that changed

- `Connect::new(remote, local_ip, settings, stream_id)` drops its last argument, the
  starting sequence number, and picks one at random.
- Build options as a `SocketOptions` struct, starting from `SocketOptions::default()`,
  and validate them with `ConnInitSettings::try_from(options)`. `SocketOptions::new`
  and its `Valid` builder (`with`, `set`, `into_value`) are gone, as are `OptionsOf`
  and `CompositeValidation`. The `Validation` trait (`is_valid`, `try_validate`) is
  private; `ConnInitSettings::try_from(options)` validates instead.
- `ConnectError::{HandshakeExpected, InductionExpected, ConclusionExpected}` no longer
  carry the packet that arrived instead.

### What is now private

Drivers pass these through without naming them, so nothing replaces them:

- The `protocol` module, `connection::status`, and the `modular_num!` macros.
- Every packet type but `Packet`, `DataPacket`, `ControlPacket`, `SocketId`,
  `PacketParseError`, `ReceivePacketError`, and `ReceivePacketResult`. `DataPacket` and
  `ControlPacket` have no public fields; a packet's public methods are `parse`,
  `serialize`, and `dest_sockid`.
- `settings::{CipherSettings, KeyMaterialRefreshSettings, KeyMaterialRefreshSettingsError}`
  and every `ConnInitSettings` field.
- `Connection::handshake`, and the `ConnectionSettings` fields a connection keeps for
  itself: `remote_sockid`, `local_sockid`, `socket_start_time`, `init_seq_num`,
  `max_recv_payload_size`, `max_flow_size`, `peer_last_seen`, `cipher`, `bandwidth`, and
  `statistics_interval`.

### Defaults

`options::Sender::buffer_size` defaults to libsrt's 8192 packets of a 1500-byte MSS's
payload (`8192 * 1456` bytes) instead of 32 packets. A driver that raised it to stop a
large keyframe stalling the sender can drop its override.

### Logging

kodecs-srt logs through `tracing` instead of `log`. A `tracing` subscriber sees its
events directly, with `socket_id`, `peer`, `local`, and `reason` fields. A `log`-only
logger sees nothing unless it installs a `tracing` subscriber that forwards to `log`,
or enables `tracing`'s `log` feature.
