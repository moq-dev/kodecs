# kodecs-rtmp

Networking-agnostic [RTMP](https://en.wikipedia.org/wiki/Real-Time_Messaging_Protocol) in pure Rust, for serving and dialing, publishing and playing.

- [`Server`](src/server.rs) takes a client from its first byte to its one publish or play request, then hands it to a `Publisher` that only receives or a `Player` that only sends.
- [`Client`](src/client.rs) mirrors it: it connects, asks to publish or play one stream, and becomes a `Publisher` that only sends or a `Player` that only receives.

Neither touches a socket or a clock. Drive every state the same way: write what its `Io` holds, read the socket into it, and poll with the time elapsed. The handshake, chunking, acknowledgements, and pings happen inside. A peer that never reads its replies stalls instead of growing memory.

Queue a frame for multiple viewers by cloning its `Bytes`. Each viewer's `Io::outgoing_slices` borrows the same payload between its own RTMP chunk headers. Pass those slices to `write_vectored`, call `Io::sent` with the number of bytes written, and check `Io::outgoing_len` before queueing more for a slow viewer. This measures wire bytes. A slice supplied by the application may retain a larger allocation. Received frames take ownership of their own payload and at most one header’s worth of extra bytes.

[`src/server.rs`](src/server.rs) and [`src/client.rs`](src/client.rs) open with the whole loop. Coming from the older sessions, see [MIGRATE.md](MIGRATE.md).

A fork of [rml_rtmp and rml_amf0](https://github.com/KallDrexx/rust-media-libs). The chunk decoder limits buffered input and in-progress messages, and receive-side AMF0 views borrow the encoded bytes and bound parsing depth.
[moq-rtmp](https://crates.io/crates/moq-rtmp) originally vendored the fork to bridge RTMP to Media over QUIC.

Licensed under [MIT](LICENSE), as the upstream crates are.

## Rattle proof boundary

The native Rattle transport drives both sessions from the simple handshake through
shutdown. It owns input, interleaved chunk assembly, flow control, AMF0 command
encoding and one outgoing queue. It reserves space before sending and commits
a reply group and its compressed header history together.

Rattle proves termination and panic freedom for the 64-bit MIR. Attached specs
bound unread input, chunk streams, outstanding message declarations and pending
replies. They also relate the outgoing cursor to the sum of the remaining packet
lengths, including after a short write.

The Rust adapters expose public types, traverse application property maps and
hold shared `Bytes` handles by slot. They turn each packet into a batch of
`IoSlice` views. Tests check this boundary and the generated Rust, including
its unsafe runtime and 32-bit builds, with interpreter cases, wire fixtures,
allocation failure injection, klaw histories and FFmpeg interoperability.
