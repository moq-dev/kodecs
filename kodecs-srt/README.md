# kodecs-srt

Sans-io [SRT](https://github.com/Haivision/srt) (Secure Reliable Transport) in live mode, in pure Rust: the HSv5 caller and listener handshakes, stream IDs, AES encryption under a passphrase, negotiated TSBPD latency, ACK/NAK retransmission, too-late packet drop, and statistics.

To call a listener, drive a `Connection`: it dials, carries media, and closes. To accept callers, drive a `Listener`, which hands out a `Connection` for each.
Neither touches a socket or a clock. Pass them each datagram your UDP socket receives, send the ones `poll_transmit` returns, and wake them when `poll_timeout` says. Give every call the time since one fixed monotonic origin as an `Instant`.
The [crate docs](https://docs.rs/kodecs-srt) show a whole driver for each.

The [migration guide](MIGRATE.md) covers API changes for drivers.

A fork of [srt-protocol](https://crates.io/crates/srt-protocol) 0.4.4 from [srt-rs](https://github.com/rosalyntg/srt-rs), with rendezvous and file mode deleted.
The crate docs describe how the fork handles malformed packets and bounds work and buffering.
[moq-srt](https://crates.io/crates/moq-srt) uses it to bridge SRT to Media over QUIC.

Licensed under [Apache-2.0](LICENSE), as the upstream crate is.

## Implementation and verification

The native Rattle core parses and writes control packets and data headers, and
handles loss lists, sequence numbers, option bounds, both sides' handshakes with
every HSv5 extension, the cutting of messages into packets, the sender's and
receiver's ARQ windows, the ACKs and NAKs that answer them, timed delivery with
drift correction, round-trip estimates, pacing and the other timers, the queue of
control packets, statistics, what an open connection does in each turn and how it
closes, and which callers a listener remembers. Rattle proves
termination and absence of panics on its MIR. Contracts also cover:

- Modular arithmetic, the 512-byte stream ID limit and progress through NAKs.
  Each step consumes one or two words and returns endpoints, even for a range
  spanning a billion packets.
- Memory. The receive window never exceeds its limit in packets or pages, the
  control queue its limits for NAKs and drop requests plus one of each other
  kind, and the ACK history 1,024 entries, whatever the peer sends.
- Delivery. A released message is whole and due. Without too-late drop, the
  receiver waits only for a repair, for more packets or for the playout time.
- Timers. An open connection never asks to be woken at once unless one of its
  deadlines is due, and a pacer without credit always waits.
- Handshakes. Whatever a peer offers, a connection that opens can receive a
  payload of at least 32 bytes, has room for a packet in flight, and sends no
  payload larger than the agreed packets hold. A listener answers a caller once, then only its repeats.
- Callers. An address holds at most two, never the same one twice, and is checked
  no later than either of their deadlines.

Rust owns the driver API, payload bytes, addresses, randomness, keyed listener
cookies, RustCrypto operations and logs, and carries out what each step of the
core decides. Klaw models, property tests, fuzzing, a
simulated lossy link and interoperability with libsrt test that shell, and the
generated Rust with its runtime. These layers are outside the MIR proof.

Git builds use the workspace's pinned snek toolchain. Published archives contain
the generated Rust and build offline with Cargo once dependencies are cached.
