# [S] Keep a kodecs-srt receiver open after the sender drops past its full buffer

## Goal

A receiver whose application stalls long enough that the sender drops more
than a receive buffer's worth of packets as too late resumes the stream at the
sender's next packet instead of aborting the connection.

## Plan

Found by the stateful simulation in
[moq-dev/kodecs#284](https://github.com/moq-dev/kodecs/pull/284): a 256-packet
receive buffer, 120 ms latency, and a 1 s application stall close the receiver
at the stall's end. The sender drops the packets the full receiver refused and
sends drop requests for them, which `ReceiveBuffer::drop_packets` clamps to its
own end and so ignores. Once the application drains the buffer, the next
packet lies more than the buffer's capacity past `seqno0`, and `push_packet`
returns `SequenceDiscrepancy`, which aborts the connection.

- Match libsrt 1.5 (`processCtrlDropReq` moves `m_iRcvCurrSeqNo` past a
  dropped range ahead of the buffer): a drop request past the buffer's end
  advances the receiver past it, counted as permanent drops, so a later packet
  lands in range.
- Add the stall as a `src/tests/stateful.rs` scenario asserting the stream
  resumes and every missing message is counted as dropped.
