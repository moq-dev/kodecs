# [M] Recover kodecs-srt's lost retransmissions and tail losses against libsrt

## Goal

`kodecs-srt` delivers every message to and from libsrt 1.5 over a lossy link
within the negotiated latency, so the live interop tests run with 5% loss each
way (`LOSS` in `kodecs-srt/tests/interop.rs`, now 0) and pass every Nightly.

## Plan

Found by `just interop` in
[moq-dev/kodecs#284](https://github.com/moq-dev/kodecs/pull/284) at 5% loss on
loopback, 200 ms latency, 0.1 ms RTT; every lossless case passes.

- Sending to libsrt (`srt-live-transmit` or `ffmpeg` receiving): libsrt
  reported 33 lost, 28 retransmissions received, 19 of them belated, and 23
  packets dropped, though each NAK was answered within 10 ms. It NAKs each loss
  once and never again, so a retransmission the link drops is gone: the sender
  arms its RTO from the last ACK, and libsrt keeps ACKing up to the gap.
  Compare with libsrt's sender, which retransmits everything past the last ACK
  on an ACK timeout (`FASTREXMIT`, `checkRexmitTimer` in `srtcore/core.cpp`)
  unless the peer promised periodic NAKs, and find why libsrt counts prompt
  retransmissions as belated (its TSBPD base from our handshake timestamp,
  which `Connect::start` leaves at zero, is the first suspect).
- Receiving from libsrt's caller: a lost final packet is never recovered. With
  no later packet the receiver can't see the gap; check whether its periodic
  full ACKs reset libsrt's ACK timeout and so keep libsrt from retransmitting.
- Fix both at the root, then set `LOSS` back to 0.05 and drop its comment.
