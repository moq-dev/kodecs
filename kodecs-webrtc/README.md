# kodecs-webrtc

`kodecs-webrtc` provides bounded, sans-I/O WebRTC media primitives. It parses
and writes RTP and RTCP, packetizes common browser codecs, and fans out one
immutable packetized payload history to independent viewers. Callers own
sockets, clocks, SRTP keys and scheduling.

The wire and ring arithmetic cores are native Rattle with checked MIR records.
The Rust shell has no `unsafe` code and supplies owned buffers, codec-specific
packetization, and the `bytes::Bytes` reference-counted payload storage.
