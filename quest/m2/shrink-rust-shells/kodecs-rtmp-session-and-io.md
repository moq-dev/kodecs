# [M] Port remaining kodecs-rtmp client, server, IO, drive, and message shells into unified Rattle

## Goal

Move all remaining production Rust protocol logic in `kodecs-rtmp`
(`server.rs` 494 LOC, `client.rs` 441 LOC, `io.rs` 297 LOC, `io/flow.rs` 121
LOC, `drive.rs` 174 LOC, `drive/server.rs` 153 LOC, `drive/client.rs` 116 LOC,
`client/session.rs` 194 LOC, `server/session.rs` 158 LOC,
`messages/owned/payload.rs` 327 LOC, `messages/owned*.rs` 410 LOC,
`amf0/*.rs` 642 LOC, `chunk_io/*.rs` 370 LOC, `handshake.rs` 118 LOC,
`time.rs` 148 LOC) into one unified native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), retiring the
Rust protocol shell while keeping single-queue OOM-atomic sends and zero
`client_send`/`server_send` or `connect_properties` speed regression.

Non-goals: re-introducing `#987`'s dual-queue per-slice FFI hop or
`connect_properties` serialize→reparse round-trip; breaking `kodecs-rtmp`
public semver or `Debug` secret redaction; or porting Rust `fuzz/`/`test/`
harnesses (owned by
[rattle-harnesses-and-fuzz](/quest/m3/rattle-harnesses-and-fuzz/README.md)).

## Plan

1. **Port unified `Client`/`Server`/`Io`/`Drive` state machines into `.rt`**:
   - Move `Io` (with a single owned outgoing ring/queue inside `.rt` — zero
     dual-queue shadowing or per-slice Rust↔Rattle hops — and OOM-atomic
     pre-reservation before mutating chunk header-compression state),
     `io/flow.rs`, `Handshake`, `ChunkDeserializer`/`ChunkSerializer`,
     `Client`/`Server`/`Publisher`/`Player`, `drive/*`, and `connect_properties`
     direct encoding (with depth-limit validation and `Debug` redaction) into
     `kodecs-rtmp`'s `.rt` core.
   - Move `amf0` and `messages/owned` validation/payload decoding/encoding glue
     into `.rt` so the Rust layer only converts `bytes::Bytes` slices and
     public error/display types until
     [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md).
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-rtmp/mir/`
     records.
   - Record before/after `just bench origin/main` timings (`client_send`,
     `server_send`, `connect_properties`, `amf0::properties`, AND
     `rtmp_client_receive` at 1/16/256 KiB plus a 16×1 KiB coalesced read
     batch, resolving `#1070`'s `+20.5%` / `+23.3%` small-client-receive
     regression before landing) in PR `## Validation`, confirming parity with
     the [single-queue baseline](https://github.com/moq-dev/kodecs/pull/1023)
     without retaining whole coalesced reads for one small frame or weakening
     fallible OOM behavior.
   - Run `nix develop --command just ci`, `just interop`,
     `just miri kodecs-rtmp`, `just semver kodecs-rtmp`, and
     `just rattle-package kodecs-rtmp`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just interop`, `just miri kodecs-rtmp`, `just semver kodecs-rtmp`, and `just rattle-package kodecs-rtmp`.

## Closes

- [#1070](https://github.com/moq-dev/kodecs/issues/1070)

## Related

- [rtmp-amf0-fast-replay-and-connect](/quest/m2/rtmp-amf0-fast-replay-and-connect.md) - follows up with `#1030` AMF0 fast replay and single-pass `connect_info`
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter
