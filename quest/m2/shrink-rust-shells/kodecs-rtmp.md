# [M] Shrink kodecs-rtmp Rust shell into proven Rattle cores

## Goal

Move the remaining pure protocol logic out of `kodecs-rtmp`'s ~3.3k LoC
handwritten Rust shell (`chunk_io/deserializer.rs`, `server/session.rs`,
`client/session.rs`, message routing, and chunk serialization glue) into proven
native-Rattle `.rt` modules covered by `kodecs-rtmp/specs/Allows.antt`, leaving
only thin `bytes::Bytes` shared-payload buffers, vectored I/O slices, and
typed `Server`/`Client`/`Publisher`/`Player` Rust wrappers.

Non-goals: porting `bytes::Bytes` payload sharing or vectored slice assembly
out of the Rust shell; changing `kodecs-rtmp`'s public API or wire behavior.

## Plan

1. **Port remaining pure chunk and session logic to `.rt`**:
   - Move chunk-stream state assembly/validation (`chunk_io/deserializer.rs`,
     `chunk_io/serializer.rs` pure header/timestamp-delta planning) and pure
     command/publish/play session state transitions (`server/session.rs`,
     `client/session.rs`, `messages/`) into `#![total]` / `#![never_panics]`
     `.rt` modules under `kodecs-rtmp/specs/Allows.antt` (`no_more` on
     fixed-buffer header/wire helpers, `fallible_allocations` on dynamic
     session buffers).
   - Keep `bytes::Bytes` zero-copy payload storage (`Io::outgoing_slices`),
     error formatting, and public Rust typestate wrappers in the thin
     `#[forbid(unsafe_code)]` Rust shell, preserving `RefUnwindSafe`.
2. **Verification**:
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-rtmp/mir/`
     records, and verify `nix develop --command just ci`,
     `just rattle-package`, all `klaw` history models, property tests, fuzz
     replays, `just interop` against FFmpeg, and
     `just bench main -- -p kodecs-rtmp` (recording before/after prod Rust LoC
     and throughput deltas in PR `## Validation`).

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, `just interop`, and `just bench`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md)
- [proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md) - AMF0 replay proof follow-up
