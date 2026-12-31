# [S] Shrink kodecs-rtmp Rust shell and harden AMF0 Values::error indexing

## Goal

Move `kodecs-rtmp`'s remaining non-trivial Rust shell logic (`ChunkDeserializer`
slab management in `chunk_io/deserializer.rs`, `amf0/serialization.rs`
recursive value encoding, `Io::outgoing_slices`/`sent` packet cursor, and
`Connect`/`Connected` property assembly) into its proven native Rattle core
under `fallible_allocations`, and eliminate the fragile unchecked subtraction
and `.unwrap_err()` in `amf0::Values::error` (`amf0/deserialization.rs:60-66`).

Non-goals: removing the three validated AMF0 replay panics before upstream
parser replay lands (owned by
[proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md));
breaking `kodecs-rtmp` public semver.

## Plan

1. **Harden `amf0::Values::error` (`kodecs-rtmp/src/amf0/deserialization.rs:60-66`)**:
   - Replace unchecked `bytes.len() - remaining` and
     `std::str::from_utf8(&bytes[end - len..end]).unwrap_err()` (currently
     called with `&[]` at `server/session.rs:152` and `client/session.rs:181`,
     relying on an implicit invariant that `InvalidString` cannot occur there)
     with checked slicing / typed error mapping that can never panic.
2. **Port remaining shell state into `kodecs-rtmp/src/*.rt`**:
   - Move `ChunkDeserializer` slab management (`chunk_io/deserializer.rs`,
     268 LOC), recursive AMF0 serialization (`amf0/serialization.rs`), and
     `Connect`/`Connected` assembly into `.rt` under `fallible_allocations`
     while keeping every existing `no_more` entry in
     `kodecs-rtmp/specs/Allows.antt` intact.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-rtmp/mir/`
     records, plus `nix develop --command just ci`, `just semver kodecs-rtmp`,
     `just interop`, and `just rattle-package kodecs-rtmp`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, `just interop`, and `just rattle-package`.

## Related

- [proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md) - validated AMF0 cursor replay
- [ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md) - isolates `amf0/allocation.rs` `unsafe`
