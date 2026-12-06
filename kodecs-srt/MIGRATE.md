# Migrating kodecs-srt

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
