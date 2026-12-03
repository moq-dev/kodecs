# kodecs-srt

Sans-io [SRT](https://github.com/Haivision/srt) (Secure Reliable Transport) in live mode, in pure Rust: the HSv5 caller and listener handshakes, stream IDs, AES encryption under a passphrase, negotiated TSBPD latency, ACK/NAK retransmission, too-late packet drop, and statistics.
Feed it the datagrams read from a UDP socket and the current time, and send the datagrams it returns; no libsrt.

A fork of [srt-protocol](https://crates.io/crates/srt-protocol) 0.4.4 from [srt-rs](https://github.com/russelltg/srt-rs), with rendezvous and file mode deleted.
It treats every field a peer sends as hostile: parsing never panics, and a peer can't make it hold state or do work beyond its buffers.
The crate docs list every change from upstream.
[moq-srt](https://crates.io/crates/moq-srt) uses it to bridge SRT to Media over QUIC.

Licensed under [Apache-2.0](LICENSE), as the upstream crate is.
