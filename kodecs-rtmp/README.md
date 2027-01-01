# kodecs-rtmp

Networking-agnostic [RTMP](https://en.wikipedia.org/wiki/Real-Time_Messaging_Protocol) in pure Rust, for serving and dialing, publishing and playing.

- [`Server`](src/server.rs) takes a client from its first byte to its one publish or play request, then hands it to a `Publisher` that only receives or a `Player` that only sends.
- [`Client`](src/client.rs) mirrors it: it connects, asks to publish or play one stream, and becomes a `Publisher` that only sends or a `Player` that only receives.

Neither touches a socket or a clock. Drive every state the same way: write what its `Io` holds, read the socket into it, and poll with the time elapsed. The handshake, chunking, acknowledgements, and pings happen inside. A peer that never reads its replies stalls instead of growing memory.

Queue a frame for multiple viewers by cloning its `Bytes`. Each viewer's `Io::outgoing_slices` borrows the same payload between its own RTMP chunk headers. Pass those slices to `write_vectored`, call `Io::sent` with the number of bytes written, and check `Io::outgoing_len` before queueing more for a slow viewer. This measures wire bytes. A small received frame can pin the entire input buffer, so copy it once before cloning it if it may wait a long time.

[`src/server.rs`](src/server.rs) and [`src/client.rs`](src/client.rs) open with the whole loop. Coming from the older sessions, see [MIGRATE.md](MIGRATE.md).

A fork of [rml_rtmp and rml_amf0](https://github.com/KallDrexx/rust-media-libs). The chunk decoder limits buffered input and in-progress messages, and receive-side AMF0 views borrow the encoded bytes and bound parsing depth.
[moq-rtmp](https://crates.io/crates/moq-rtmp) originally vendored the fork to bridge RTMP to Media over QUIC.

Licensed under [MIT](LICENSE), as the upstream crates are.

## Rattle proof boundary

AMF0, chunk and header planning, the assembly of split messages, the simple handshake,
session state machines, Enhanced RTMP capability parsing, flow control, and wire byte accounting
are native Rattle cores. Rattle proves termination and panic freedom for their 64-bit `core` and
`alloc` MIR. The Rust shell selects the `connect` properties, stores input and whole messages,
and queues each outgoing payload with its headers. Tests check that the cursor counts the
unsent bytes in that queue, including after short writes. The generated `mir2rs` translation
and runtime contain unsafe implementation details and are tested, as are `rustc`, the Rust shell,
and 32-bit target builds. The wire cores have interpreter parity and allocation tests.
Session, flow-control, capability, and I/O cores are covered by Rust, klaw, fuzz, conformance, and
FFmpeg interoperability suites.
