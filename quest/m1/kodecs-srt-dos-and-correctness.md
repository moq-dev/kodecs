# [M] Fix kodecs-srt DoS, timer/wraparound bugs, and hot-path crypto allocs

## Goal

Close `kodecs-srt`'s listener memory-DoS, ACK/RTO state-machine, key-replay,
clock-sync, and arithmetic-overflow bugs, eliminate per-packet crypto
allocations and unnecessary receive-buffer scans, and enforce sans-io clock
discipline and deterministic RNG injection.

## Plan

Implementation:

- **Listener and wire DoS fixes**:
  - In `kodecs-srt/src/listener/mod.rs`, only retire replaced sessions that
    reached `Open` or `Rejecting` (matching `remove_session`), and bound
    `self.retired` independently of live sessions so repeated rejected
    handshakes for distinct caller identities on the same address cannot grow
    `retired` unboundedly; require admission to account for still-valid
    retirement records and strengthen `assert_bounded`.
  - Cap each NAK `CompressedLossList` in
    `kodecs-srt/src/protocol/receiver/buffer.rs` to `max_payload_size` so loss
    reports never exceed MSS/MTU.
  - Bound wire `rtt_mean` / `rtt_variance` in `packet/control/mod.rs` and
    replace non-transitive cyclic `Ord` usage in `KeyedPriorityQueue` /
    `BTreeSet` (`protocol/sender/buffer.rs`) with monotonic ordering relative
    to the active window so a hostile Full ACK cannot corrupt `rto_queue` or
    stall RTO for 35.8 minutes.
- **State-machine, crypto, and clock correctness**:
  - Fix the inverted `AckHistoryWindow::is_finished` condition
    (`lrsn >= self.largest_ack2_dsn`) in
    `kodecs-srt/src/protocol/receiver/history.rs`.
  - Prevent 2-rotation-old KM packet replay from overwriting the active key in
    `kodecs-srt/src/protocol/encryption/stream.rs`, and zeroize plaintext keys,
    KEKs, passphrases, and unwrap scratch buffers on drop/rotation.
  - Keep clock-offset drift sampling on control timestamps (avoiding media
    queuing and retransmission delay from distorting drift), track the 32-bit
    timestamp epoch separately if data traffic needs to advance it, and pass
    `ConnectionSettings::rtt` from the handshake into `Sender`, `Receiver`, and
    `Timers`.
  - Include `statistics` and `Output::keepalive` in `Timers::next_timer`, and
    expose `MultiplexListener::next_timer(&self, now: Instant) -> Instant`.
  - Fix `TimeSpan`, `Timer::elapsed_periods` (`u128 -> u32` truncation and idle
    credit bursts), `Rtt::mean_as_duration().unwrap()`, `ModularNum` sub
    underflow, `arq.rs` zero-interval division, `options/units.rs` divisions by
    zero, `Sender::is_valid()` zero `send_buffer_size`, `SocketId(0)` sampling,
    and `NextInputContext::input_from` unwrap panic.
- **Hot-path cleanup and sans-io discipline**:
  - Mutate `Bytes` in place (`try_into_mut`) when uniquely owned and cache the
    expanded AES block cipher in `protocol/encryption/` instead of calling
    `to_vec()` and `Aes*Ctr::new` per packet.
  - Only arm the `nak` timer when loss exists, and compute `lost_list_index` in
    O(1) instead of scanning `ReceiveBuffer` every 20 ms.
  - Inject deterministic RNG for `Connect`, `MultiplexListener`, and encryption
    key generation, and add `kodecs-srt/clippy.toml` +
    `#![deny(clippy::disallowed_methods, clippy::disallowed_types)]` (matching
    `kodecs-rtmp`).
- Add unit and `proptest` coverage for every fix (`ControlPacket` round-trips,
  `TimeSpan`/`Timer`/`ModularNum` boundaries, inverted `is_finished`, listener
  conclusion-flood bound, NAK MTU cap, KM replay rejection).

## Related

- [SRT reject reason](/quest/m1/kodecs-srt-reject-reason.md) - listener rejection API
