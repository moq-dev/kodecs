# kodecs-rtmp

Networking-agnostic [RTMP](https://en.wikipedia.org/wiki/Real-Time_Messaging_Protocol) in pure Rust, for serving and dialing, publishing and playing.

- [`Server`](src/server.rs) takes a client from its first byte to its one publish or play request, then hands it to a `Publisher` that only receives or a `Player` that only sends.
- [`Client`](src/client.rs) mirrors it: it connects, asks to publish or play one stream, and becomes a `Publisher` that only sends or a `Player` that only receives.

Neither touches a socket or a clock. Drive every state the same way: write what its `Io` holds, read the socket into it, and poll with the time elapsed. The handshake, chunking, acknowledgements, and pings happen inside. A peer that never reads its replies stalls instead of growing memory.
[`src/server.rs`](src/server.rs) and [`src/client.rs`](src/client.rs) open with the whole loop. Coming from the older sessions, see [MIGRATE.md](MIGRATE.md).

A fork of [rml_rtmp and rml_amf0](https://github.com/KallDrexx/rust-media-libs). The chunk decoder limits buffered input and in-progress messages, and receive-side AMF0 views borrow the encoded bytes and bound parsing depth.
[moq-rtmp](https://crates.io/crates/moq-rtmp) originally vendored the fork to bridge RTMP to Media over QUIC.

Licensed under [MIT](LICENSE), as the upstream crates are.
