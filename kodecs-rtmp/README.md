# kodecs-rtmp

Networking-agnostic [RTMP](https://en.wikipedia.org/wiki/Real-Time_Messaging_Protocol) in pure Rust: the handshake, the chunk/message codec, AMF0, and the client and server session state machines.
[`Server`](src/server.rs) takes a client from its first byte to its one publish or play request, then hands it to a publisher that only receives or a player that only sends.
The older sessions work after a separate handshake: feed each session the bytes read from a socket and the monotonic time elapsed since you created the session. Write back the bytes it returns. For the updated method signatures, see [MIGRATE.md](MIGRATE.md).

A fork of [rml_rtmp and rml_amf0](https://github.com/KallDrexx/rust-media-libs). The chunk decoder limits buffered input and in-progress messages, and receive-side AMF0 views borrow the encoded bytes and bound parsing depth.
[moq-rtmp](https://crates.io/crates/moq-rtmp) originally vendored the fork to bridge RTMP to Media over QUIC.

Licensed under [MIT](LICENSE), as the upstream crates are.
