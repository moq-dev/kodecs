# [S] Keep a kodecs-srt receiver open after the sender drops past its full buffer

## Goal

A receiver whose application stalls long enough that the sender drops more
than a receive buffer's worth of packets as too late resumes the stream at the
sender's next packet instead of aborting the connection.

## Plan

Found by the stateful simulation in
[moq-dev/kodecs#284](https://github.com/moq-dev/kodecs/pull/284): a 256-packet
receive buffer, 120 ms latency, and a 1 s application stall close the receiver
at the stall's end. The sender drops the packets the full receiver refused as
too late, but announces nothing: its `Drop` action in `Sender::on_snd_event`
only counts them (`tx_dropped_data`), and drop requests go out only from
`handle_nak_packet` for NAKed ranges already dropped. Once the application
drains the buffer, the next packet lies at least the buffer's capacity past
`seqno0` with the buffer empty, and `ReceiveBuffer::push_packet` returns
`SequenceDiscrepancy`, which aborts the connection.

- Match libsrt 1.5 on both ends. Its sender announces each too-late drop with
  `UMSG_DROPREQ` (`sndDropTooLate` in `srtcore/core.cpp`), so do the same from
  the `Drop` action. Its receiver takes a drop request past its buffer's end
  by moving `m_iRcvCurrSeqNo` past the range (`processCtrlDropReq`), where
  `ReceiveBuffer::drop_packets` now clamps the range to the buffer and ignores
  the rest; advance past it instead, counted as permanent drops.
- Add the stall as a `src/tests/stateful.rs` scenario asserting the stream
  resumes and every missing message is counted as dropped.
