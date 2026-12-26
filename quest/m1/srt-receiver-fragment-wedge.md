# [S] Prevent SRT ReceiveBuffer head-of-line wedge on malformed fragments when TLPKTDROP is off

## Goal

When `too_late_packet_drop = false`, malformed or unclosed message fragments at
the head of `kodecs-srt`'s `ReceiveBuffer` are discarded cleanly instead of
permanently wedging message delivery for the rest of the connection.

Non-goal: changing the SRT wire protocol, sender pacing, `too_late_packet_drop = true`
expiration paths, or handshake options.

## Plan

Verified defect:

- **Location**: `kodecs-srt/src/protocol/receiver/buffer.rs`:
  `ReceiveBuffer::discard_abandoned_prefix`, `ReceiveBuffer::message_packet_count_at`,
  `ReceiveBuffer::pop_next_message`; `kodecs-srt/src/protocol/pending_connection/hsv5.rs`:
  `accept_hsv5_handshake` (`:167`) and `StartedInitiator::finish_hsv5_initiation`
  (`:281`).
- **State sequence**:
  1. Negotiate a connection with `too_late_packet_drop = false` (set whenever the
     peer omits `SrtShakeFlags::TSBPDSND` in HSV5).
  2. Receive either:
     - a single packet at the head of `ReceiveBuffer` with
       `message_loc = PacketLocation::LAST` (missing `FIRST`), or
     - an unclosed fragment `seq = 0 (FIRST, msg = 1)` followed by a new
       message `seq = 1 (FIRST | LAST, msg = 2)`, followed by valid packets
       `seq = 2, 3, ...`.
  3. `ReceiveBuffer::discard_abandoned_prefix` sees
     `self.discarding_fragments == false` and returns upon encountering `LAST`,
     without checking the framing invariants `ReceiveBuffer::message_packet_count_at(0)`
     enforces (`FIRST` at index 0, `!FIRST` and matching `message_number` at
     `index > 0`).
  4. `ReceiveBuffer::pop_next_message` gets `None` from
     `message_packet_count_at(0)`, calls `drop_too_late_packets` (which returns
     `Ok(None)` immediately when `!self.too_late_packet_drop`), and never
     advances `self.start`. Even `finish()` on EOF does not clear it when the
     trailing packet carries `PacketLocation::LAST`.
- **Observable failure**: A single malformed or unclosed fragment permanently
  wedges message delivery for all subsequent valid packets until the receive
  buffer fills up (`BufferFull`).

Implementation steps:

1. Align `ReceiveBuffer::discard_abandoned_prefix`
   (`kodecs-srt/src/protocol/receiver/buffer.rs`) with
   `ReceiveBuffer::message_packet_count_at`'s framing invariants:
   - At `count == 0`, discard any received packet lacking
     `PacketLocation::FIRST` unconditionally (whether or not
     `discarding_fragments` was set).
   - At `count > 0`, if a consecutive packet carries `PacketLocation::FIRST` or
     a different `message_number` than `self.received[0]`, discard the broken
     prefix `[0..count]` (`self.discard_before(next)`) and restart from `next`
     without discarding `next` itself.
2. Add unit tests in `kodecs-srt` covering both wedge patterns under
   `too_late_packet_drop = false`:
   - Leading `LAST`-only packet followed by a valid single-packet message
     delivers the valid message without stalling.
   - Unclosed `FIRST` fragment (`msg = 1`) followed by `FIRST | LAST` (`msg = 2`)
     discards the unclosed fragment and delivers `msg = 2` (and subsequent
     messages).
   - Unclosed `FIRST` fragment (`msg = 1`) followed by a packet with a different
     `message_number` (`msg = 2`, non-`FIRST`) discards the broken prefix and
     recovers on the next valid `FIRST` message.
3. Verify with `nix develop --command just ci`.

## Hosts

- linux - `just ci` runs the `kodecs-srt` test and model suite on Linux

## Related

- [Port kodecs-srt to native Rattle](/quest/m2/rattle-port/kodecs-srt.md) - live user-facing bug fix lands in `m1` ahead of the Rattle port
