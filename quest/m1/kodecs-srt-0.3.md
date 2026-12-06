# [S] Ship kodecs-srt 0.3 without always-zero stats and unread options

## Goal

Ship `kodecs-srt` 0.3 removing the 21 always-zero statistics fields, all unread
protocol and connect options, and `caller::Connect::handle_tick`'s unused `now`
parameter, so monitoring and callers cannot rely on silent zeros or no-op
options. Non-goal: implementing the missing statistics (tracked in
`moq-dev/moq`'s `quest/m3/srt-link-health.md`) or changing SRT wire behavior.

## Plan

Found by the bloat audit ([#156](https://github.com/moq-dev/kodecs/pull/156)).
`moq-dev/moq` does not depend on `kodecs-srt` yet (planned in
`moq:quest/m3/srt-fork.md`), so breaking 0.3.0 now has no downstream churn, and
`moq:quest/m3/srt-link-health.md` will later re-add only the statistics fields
it actually populates.

Settled decision (2026-12-06, `/quest-import` of
[#163](https://github.com/moq-dev/kodecs/issues/163)):

- `options::Connect`: ✅ remove all driver-only socket options in
  `options::Connect` (`local`, `timeout`, `linger`, `ip_ttl`,
  `udp_recv_buffer_size`, `udp_send_buffer_size`, which `kodecs-srt` either
  ignores or only validates and discards) along with the 3 unread protocol
  options, keeping `kodecs-srt`'s options strictly to what the sans-io state
  machine honors; socket binding, timeouts, linger, TTL, and UDP buffer sizing
  belong in the tokio driver (`moq-srt`) (rejected: keeping `Connect` fields as
  inert driver config inside `kodecs-srt`).

Items to remove:

- `SocketStatistics` (`kodecs-srt/src/statistics/mod.rs`): remove the 17
  never-populated fields (`rx_clock_drift_mean`, `rx_clock_drift_stddev`,
  `tx_buffer_time`, `tx_unique_bytes`, `tx_retransmit_bytes`, `tx_snd_period`,
  `tx_flow_window`, `tx_unacknowledged_data`, `tx_average_rtt`,
  `rx_average_rtt`, `tx_bandwidth`, `rx_bandwidth`,
  `tx_buffer_available_bytes`, `rx_buffer_available_bytes`,
  `rx_acknowledged_data`, `rx_acknowledged_bytes`, `rx_belated_time`).
- `ListenerStatistics` (`kodecs-srt/src/listener/statistics.rs`): remove the 4
  never-populated fields (`rx_bytes`, `tx_bytes`, `delegated_bytes`,
  `cx_accepted`).
- Driver-only `Connect` options and their validation: delete `options::Connect`
  (`options/connect.rs`, all 6 fields: `local`, `timeout`, `linger`, `ip_ttl`,
  `udp_recv_buffer_size`, `udp_send_buffer_size`) and `SocketOptions.connect`,
  together with `OptionsError::{InvalidIpTtl, UdpReceiveBufferTooLarge,
  UdpSenderBufferTooLarge}` and their validation checks and tests in
  `options/socket.rs` (note the UDP buffer checks previously rejected valid
  48 KB SRT buffers against the default 64 KB UDP buffers).
- Unread protocol options: `options::Receiver::{reorder_tolerance_max,
  drift_tracer}` (`options/receiver.rs`), and
  `options::Sender::intensive_retransmission` (`options/sender.rs`).
- `caller::Connect::handle_tick` (`protocol/pending_connection/connect.rs`):
  drop the unused `_now: Instant` parameter.

Add a brief migration note in `kodecs-srt` if it carries a `MIGRATE.md` or in
the PR `## Impact`, and run `just ci`.

## Closes

- [#163](https://github.com/moq-dev/kodecs/issues/163)
