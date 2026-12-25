# [L] Demand-driven kodecs-srt sender with bounded bursts and vanished-peer check

## Goal

Replace `kodecs-srt`'s eager `Output` media queue and `refuse_retransmission` rollback with demand-driven media transmission inside `Connection::poll_transmit`, fix single-packet burst dripping ([moq-dev/kodecs#448](https://github.com/moq-dev/kodecs/issues/448), unblocking [moq-dev/moq#13033](https://github.com/moq-dev/moq/issues/13033) GSO sends), re-measure/close remaining vanished-peer egress amplification on current `main` ([moq-dev/kodecs#435](https://github.com/moq-dev/kodecs/issues/435)), and delete the ~16 legacy `srt-rs` sender/engine unit tests subsumed by `klaw` models and `proptest` alongside `refuse_retransmission` cleanup, keeping wire format compatible (breaking API changes to `moq-dev/moq` are allowed where they simplify the sender). Leaves listener ignored-caller clock replay ([moq-dev/kodecs#530](https://github.com/moq-dev/kodecs/issues/530)) out of scope.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` + `/quest-brainstorm`):

- ✅ Demand-driven `poll_transmit`: keep `Output` for control packets only, pace media through a bounded burst token bucket (`#448`), delete `refuse_retransmission` and media `DataPacket` cloning into `Output`, and handle vanished-peer amplification (`#435`) based on current `main` behavior (rejected: throwing away a spike first; incremental patches keeping `Output`'s media queue and rollback state).
- ✅ Closed [moq-dev/kodecs#390](https://github.com/moq-dev/kodecs/issues/390) as already fixed by [moq-dev/kodecs#409](https://github.com/moq-dev/kodecs/pull/409) (`c13f4605`); kept [moq-dev/kodecs#530](https://github.com/moq-dev/kodecs/issues/530) out of this sender quest (rejected: folding `#530` into this quest; closing `#530` as won't-fix).
- ✅ Folded legacy `sender/buffer/test.rs` and `connection/engine/test.rs` test pruning (~16 tests, ~530 LoC) into this quest and allowed breaking `moq-dev/moq` API changes where they simplify the sender (decided 2026-12-24, `/quest-plan` test-pruning audit).
- ✅ Folded NAK `DropRequest` coalescing/bounding, bounded `Output` control-queue growth, and `StreamId` 512-byte wire parsing cap into this sender/control-output rewrite to avoid merge conflicts on `sender/mod.rs` and `output/mod.rs` (decided 2026-12-25, maintainer-delegated, `/quest-plan` audit).

Background: [moq-dev/kodecs#355](https://github.com/moq-dev/kodecs/pull/355) took 18 review rounds and `kodecs-srt/src/protocol/sender/buffer.rs` accumulated 33 high/medium findings because `run_timers` eagerly mutates `SendBufferEntry` and clones `DataPacket`s into `Output::packets` before `poll_transmit(now, budget, max_datagrams, buf)` knows the driver's `budget` or `max_datagrams`.

Architecture:

1. **Control-only `Output` + demand-driven media in `poll_transmit`**:
   - Keep `Output` strictly for control packets (handshakes, ACK, ACK2, NAK, DropReq, KeyRefreshRequest, KeepAlive, Shutdown). Delete `Output::send_data`, `Output::retransmissions`, `Output::has_retransmission`, and `SendBuffer::refuse_retransmission`.
   - **Bound control-queue growth & `StreamId` parsing**: in `handle_nak_packet` (`kodecs-srt/src/protocol/sender/mod.rs:189-216`), coalesce contiguous/overlapping dropped sequence ranges and cap `DropRequest` control packets queued per NAK (and bound `Output`'s control queue in `protocol/output/mod.rs:15,36-40`) so a single 1,456-byte NAK listing 364 disjoint dropped sequences cannot enqueue 364 unpaced control packets. In `le_bytes_to_string` (`kodecs-srt/src/packet/control/srt.rs:320`), enforce SRT's 512-byte `StreamId` limit (`draft-sharabayko-mops-srt-01 §3.2.1.3`, matching `options/stream_id.rs:40`) before calling `Vec::with_capacity(le_bytes.remaining())`.
   - Advance pacing credit in `Timers` / `Sender` on `handle_timeout` and `poll_transmit` (removing the recursive `self.pace(now, 1)` loop inside `offer_packets`).
   - In `Connection::poll_transmit(now, budget, max_datagrams, buf)`: drain queued control packets first, then pull media from `SendBuffer` up to `max_datagrams` / `MAX_TRANSMIT` while pacing credit remains.
   - Before mutating a `SendBufferEntry` for a NAK or RTO repair, check `budget - transmit.retransmitted` against the repair's payload size (and check `Offer::Leave` segment-size compatibility for GSO batching). If a repair exceeds `budget`, remove it from immediate work by assigning a deferred re-offer deadline (at the next RTO interval, without incrementing `transmit_count` or marking it sent, so `has_packets_to_send` and `next_deadline` sleep until that deadline instead of spinning the driver on every ~10 µs pacing slot when `budget == 0`), and fall through to new data in the same turn. Serialize directly into `buf` without cloning `DataPacket` into an intermediate queue.
   - Preserve key-rotation (`KeyRefreshRequest` emitted before the packet encrypted under the new key), too-late drop emission (`Drop` control requests still run on `handle_timeout` even if `poll_transmit` isn't called), closing tail-retry, and KeepAlive behavior (reset KeepAlive when any packet actually leaves `poll_transmit`, and fire KeepAlive if all due repairs were deferred and nothing left).
2. **Bounded burst pacing (`#448`)**:
   - Initialize the send timer period from the sender's bandwidth ceiling (1 Gbps under `LiveBandwidthMode::Unlimited`, i.e., ~10 µs for 1,316 B) at connection open instead of hardcoding `Duration::from_millis(1)` in `Timers::new` for the first 100 ms.
   - Allow a bounded burst of ready packets per transmit turn (rather than resetting to `Some(1)` on idle→busy in `Timers::check_snd`) so pushing a 25 ms live slot drains together into GSO `Transmit` batches (`max_datagrams > 1`) while capping burst size to avoid raising loss through a shallow bottleneck (validate burst bound with a simulation matching a 50 ms shallow bottleneck and check `moq-srt`'s `srt_gateway` `bloated` case if available).
3. **Vanished-peer egress re-measurement and fix (`#435`)**:
   - `#435`'s 6× measurement predates commit `54d15c51` ([moq-dev/kodecs#454](https://github.com/moq-dev/kodecs/pull/454)), which replaced per-packet timeout queues with `next_rto` timing out only `buffer[0]` and `last`.
   - First reproduce `#435`'s silent-peer simulation on current `main` (checking specifically whether each newly exposed `buffer[0]` still fires RTO right before `drop_too_late_packets` pops it, producing ~2× egress).
   - If amplification remains on `main`, suppress redundant `buffer[0]`/tail RTO repeats once the peer has been silent past a few RTTs (grounded in `rtt` + variance) so egress stays near 1× stream rate with a regression test. If `54d15c51` already eliminated amplification, add a regression test pinning the behavior and close `#435` without adding an extra silence state.
4. **Adversarial invariants, legacy test pruning, & verification**:
   - Delete legacy `srt-rs` unit tests subsumed by `protocol::sender::model::*`, `connection::engine::model::link`, `connection::engine::status::model::*`, `tests::session`, and `tests::stateful` while touching these files:
     - `kodecs-srt/src/protocol/sender/buffer/test.rs`: delete `send_packets`, `nak_retransmit`, `ack`, `nak` (verify coverage via `arq_recovers_loss` and `a_repeated_nak_spares_the_repair_in_flight`), `nak_then_ack`, `drop_too_late_packets`, `buffer_duration_size`, `flow_window_exceeded`, `max_send_buffer_size`, and `loss_then_fill_buffer` (zero assertions) (~10 tests, ~320 LoC). **Keep** protected `"good tests"` (`rto_retransmit`, `only_unacknowledged_packets_count_as_dropped`, `loss_ranges_spanning_half_the_space`, `a_repeated_nak_spares_the_repair_in_flight`, `queued_plaintext_rotates_at_send_and_retains_retransmittable_keys`, `closing_retries_the_tail_once`, `ack_credit_*`, `startup_retry_observes_the_feedback_delay`, `first_nak_repair_*`).
     - `kodecs-srt/src/connection/engine/test.rs`: alongside deleting the 3 `refuse_retransmission` tests (lines 508–629), trim/consolidate `gap_feedback_repair_and_timer_only_playout` (lines 184–232), `input_data_close` (lines 362–422), and the 4 overlapping shutdown timing tests (lines 810–894) (~6 tests, ~210 LoC). **Keep** protected `"good tests"` (`too_late_packet_drop`, `only_a_keepalive_or_a_matched_ack2_samples_drift`, `drop_requests_answer_only_packets_the_peer_can_miss`, `a_nak_fits_the_negotiated_segment`, `closing_after_receiving_awaits_no_ack2`, `a_split_driver_keeps_pacing_after_idling`).
   - Update `kodecs-srt`'s unit tests, `klaw` history/checker models, and `srt_connection`/`srt_caller` fuzz targets to cover: zero state corruption and zero 10 µs timer spin across arbitrary `budget` (including `0`) and `max_datagrams` sequences, O(1)/bounded NAK handling, vanished-peer egress near 1× stream rate (`#435`), multi-packet GSO burst draining from `t = 0` (`#448`), and `just interop` against libsrt (`5%` bidirectional loss + encryption).
   - Run `nix develop --command just ci` and `nix develop --command just interop`.

## Closes

- [#435](https://github.com/moq-dev/kodecs/issues/435)
- [#448](https://github.com/moq-dev/kodecs/issues/448)

## Related

- [Replace kodecs-srt receive VecDeque with an O(1) ring and fuse TX encryption](/quest/m1/kodecs-srt-zero-copy-ring.md) - complementary `poll_transmit` TX encryption fusion and O(1) receive ring
- [#530](https://github.com/moq-dev/kodecs/issues/530) - separate listener ignored-caller clock issue
- [moq-dev/moq#13033](https://github.com/moq-dev/moq/issues/13033) - downstream `moq-srt` GSO batching waiting on `#448`
