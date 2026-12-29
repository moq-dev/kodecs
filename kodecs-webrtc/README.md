# kodecs-webrtc

`kodecs-webrtc` provides bounded, sans-I/O WebRTC media primitives. It parses
and writes RTP and RTCP, packetizes common browser codecs, and fans out one
immutable packetized payload history to independent viewers. It also reads and
writes WHIP and WHEP descriptions and keeps an ICE path to each peer. Callers own
sockets, clocks, randomness, SRTP keys and scheduling.

## Signaling

- `parse_offer`, `write_answer` and their opposites handle SDP with one BUNDLE
  transport and `rtcp-mux`. A malformed or contradictory description fails with an
  `SdpError`, and an answer has to match its offer.
- `IceAgent` checks, nominates and keeps consent on one component, as a lite server or
  a full agent in either role. Send media only to `selected`, and take it only from a
  `proven` address.
- `IceMux` finds the session for each datagram on a shared port, by username fragment,
  transaction or source address.
- `StunMessage` and `write_stun` are the Binding messages underneath.

A lite agent also checks the source of each authenticated request, at most twice, before
it sends media there. A signature does not prove an address, so without this a peer could
aim a stream at someone else. Peers have to answer these checks, as RFC 8445 requires of
any full agent. TURN, trickled candidates, ICE restarts and link-local addresses are out
of scope.

## Trust

The wire formats, ring arithmetic, ICE state machine, mux policy and SDP grammar are
native Rattle with checked MIR records, proven to end and never panic. STUN, RTP and
RTCP never allocate, and SDP reports a failed allocation.

The Rust shell has no `unsafe` code. It supplies owned buffers, codec-specific
packetization, the `bytes::Bytes` reference-counted payload storage, HMAC-SHA1 from the
pure-Rust `hmac` and `sha1` crates, and the mux's address index.
