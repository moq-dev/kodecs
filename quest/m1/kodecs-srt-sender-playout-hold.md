# [S] Hold kodecs-srt's outgoing SHUTDOWN until peer TSBPD plays out the tail

## Goal

Hold `kodecs-srt`'s outgoing `SHUTDOWN` on graceful sender close until the last
packet's TSBPD playout time plus margin has passed (capped by the existing
`2 * send_tsbpd_latency` sender drain deadline) so `libsrt` receivers play out
the full tail instead of dropping up to one latency window of buffered media.

Non-goals: adding a new `SRTO_LINGER`-style socket option or opt-in mode, or
delaying teardown when no data was sent or when the peer closes, goes idle, or
the socket fails first.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#357](https://github.com/moq-dev/kodecs/issues/357)): ✅ hold outgoing
`SHUTDOWN` unconditionally on graceful sender close, bounded by the existing
sender drain deadline (no opt-in option). Downstream reproduction:
[moq-dev/moq#12370](https://github.com/moq-dev/moq/pull/12370) (`just test ts --srt`
exporting to FFmpeg's `libsrt` at 1 s latency loses up to ~1 s of tail packets
because `libsrt` drops TSBPD-buffered packets upon receiving `SHUTDOWN`,
whereas `kodecs-srt`'s own receiver drains on `SHUTDOWN`).

- **Track the latest sent source origin on `Sender`**:
  - In `kodecs-srt/src/protocol/sender/mod.rs`, record the latest sent packet's
    source `Instant` (`last_origin: Option<Instant>`) as media is accepted and
    transmitted (`SenderContext::handle_data` / `on_snd_event`).
  - Leave `last_origin` as `None` when no data was sent so an idle sender still
    sends `SHUTDOWN` immediately once flushed.
  - Handle stale or future caller-supplied timestamps safely: compute
    `hold_until = last_origin.saturating_add(send_tsbpd_latency).saturating_add(margin)`
    and cap it by the existing sender drain deadline (`timeout = close_at + 2 * send_tsbpd_latency`).
    A stale past timestamp produces `hold_until <= now` (satisfied immediately
    without stalling or spinning); a future timestamp is capped at `timeout` so
    it can never delay close past the existing drain bound.
- **Playout margin**:
  - Use half the sender's current RTT estimate (`send_buffer.rtt().mean_as_duration() / 2`,
    which starts at the handshake's initial RTT) plus the receiver clock-drift
    tolerance (`SynchronizedRemoteClock::DRIFT_DEVIATION_TOLERANCE` = 5 ms in
    `kodecs-srt/src/protocol/receiver/time.rs`, shared via a single constant
    rather than duplicating the value).
- **State machine and `klaw` invariants**:
  - Update `ConnectionStatus::check_sender_shutdown` and
    `ConnectionStatus::next_check` in `kodecs-srt/src/connection/status.rs`
    (and their call sites in `kodecs-srt/src/connection/mod.rs`) so
    `SenderStatus::Shutdown -> Drain` (which queues `ControlTypes::Shutdown` in
    `DuplexConnection::check_timers`) waits until
    `(send_buffer_flushed && output_empty && now >= hold_until) || now >= timeout`
    when a playout hold is active.
  - In `next_check`, when `SenderStatus::Shutdown(timeout)` has
    `send_buffer_flushed && output_empty` and `now < hold_until.min(timeout)`,
    return `Some(hold_until.min(timeout))` instead of `Some(now)`, and return
    `Some(now)` once `now >= hold_until.min(timeout)`. Compute the effective
    hold deadline once (or via one shared helper called by both `next_check`
    and `check_sender_shutdown`) so both always agree and `NoSpin`,
    `ClosingCloses`, `SenderDrainEnds`, and `SenderDrainKeepsMedia` hold even
    if RTT updates during drain.
  - Keep peer-initiated closes (`handle_shutdown_packet`, `on_socket_closed`,
    `peer_idle`, `abort`) unaffected so the playout hold never delays teardown
    when the peer closes or goes idle first.
  - Extend `kodecs-srt/src/connection/status/model.rs` to model the playout hold
    (hold before timeout, hold capped by timeout, no-data close, and peer-close
    preemption) so `klaw` exhaustively verifies `NoSpin` and liveness.
- **Tests and interop verification**:
  - Add mocked-`Instant` unit tests in `kodecs-srt/src/connection/test.rs`
    covering: graceful close holding `SHUTDOWN` past
    `last_origin + send_tsbpd_latency + margin` after ACKs flush the buffer;
    capping at `2 * send_tsbpd_latency` (including future caller timestamps);
    stale past timestamps not stalling; no-data sender closing immediately; and
    peer `SHUTDOWN` / `PeerIdle` preempting the hold.
  - Run `nix develop --command just ci` and `just interop` (adding or tightening
    a tail-completeness check against `libsrt` in `kodecs-srt/tests/interop.rs`
    to confirm the last packets sent just before local close arrive at `libsrt`
    before teardown).

## Closes

- [#357](https://github.com/moq-dev/kodecs/issues/357)

## Related

- [Report why a kodecs-srt connection closed](/quest/m1/kodecs-srt-close-cause.md) - also updates `ConnectionStatus` and `status/model.rs`
