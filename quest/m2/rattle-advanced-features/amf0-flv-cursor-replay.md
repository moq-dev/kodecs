# [S] Prove replay of validated AMF0 and FLV cursors

## Goal

Remove the three validated AMF0 iterator and lookup panics in `kodecs-rtmp`
(`kodecs-rtmp/src/amf0/deserialization.rs:99,110,122`) and the validated track
iterator panic in `kodecs-flv` (`kodecs-flv/src/shell.rs:391`). Preserve the
public Rust API, including lifetime covariance, and validate whole messages
before yielding borrowed values. Keep decoding allocation-free (`no_more`).

## Plan

Decided 2026-12-29 (afk, `/quest-afk`): retain the replay checks until the
parser proof and lifetime requirements below are met.

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Unblock and rename from `proof-hygiene-and-table-reflection.md` to
  `amf0-flv-cursor-replay.md` — both prior waits are resolved
  ([kixel-ai/rattle#100](https://github.com/kixel-ai/rattle/issues/100) closed
  `NOT_PLANNED` because Rattle already supports constructor-established cursor
  invariants via struct `ghost` fields + pure AnTT `Parser` specs as worked in
  `rattle/examples/zlib/format/`; and
  [kixel-ai/snek#682](https://github.com/kixel-ai/snek/issues/682) shipped in
  pinned `snek-v0.3.0`) (rejected: dropping this quest and keeping the four
  validated-cursor replay panics).

1. **Prove parser replay via struct `ghost` invariants and pure AnTT `Parser`
   specs**:
   - Follow `rattle/examples/zlib/format/` (`specs/Parser.antt`, `src/deflate.rt`,
     `proofs/Parsing.antt`): express validated AMF0 (`kodecs-rtmp`) and FLV
     track (`kodecs-flv`) cursor validity with struct `ghost` invariant fields
     paired with pure AnTT `Parser` specifications and checked refinement
     (`ensures { result leaving rest ≡ twin.parse input }`).
   - Prove validation establishes a cursor invariant that each read preserves,
     including after restricting a nested AMF0 container to its own bytes and
     resetting depth. Never turn a failed reparse into an end of iteration.
2. **Export covariant opaque read-only cursors through `mir2rs`**:
   - Carry the validated cursors across the `mir2rs` boundary using
     `kixel-ai/snek#682`'s lifetime-covariant opaque borrows without exposing a
     constructor for arbitrary bytes and counts.
   - Delete the four `.expect(...)` replay panics at
     `kodecs-rtmp/src/amf0/deserialization.rs:99,110,122` and
     `kodecs-flv/src/shell.rs:391`.
3. **Verify**:
   - Add compile-time lifetime-covariance tests for the public `kodecs-rtmp`
     AMF0 and `kodecs-flv` track iterators, verify AMF0 benchmarks do not
     regress, preserve `no_more` in `specs/Allows.antt`, run
     `just rattle-prove` on Linux, and run `nix develop --command just ci`,
     `just semver kodecs-rtmp kodecs-flv`, and
     `just rattle-package kodecs-rtmp kodecs-flv`.

## Hosts

- linux - refresh MIR, check offline packages, and run `just ci` and `just semver`.

## Related

- [kixel-ai/rattle#100](https://github.com/kixel-ai/rattle/issues/100) - closed `NOT_PLANNED` (already expressible via struct `ghost` invariants + pure AnTT `Parser` specs)
- [kixel-ai/snek#682](https://github.com/kixel-ai/snek/issues/682) - shipped in pinned `snek-v0.3.0` (covariant opaque read-only cursors)
