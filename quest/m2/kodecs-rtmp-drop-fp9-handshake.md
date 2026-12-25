# [S] Drop Flash Player 9 HMAC handshake and rind dependency from kodecs-rtmp

## Goal

Remove Adobe Flash Player 9 HMAC-SHA256 handshake code, JWPlayer Flash test vectors, and the `rind` dependency (its sole workspace consumer) from `kodecs-rtmp`, speaking only the standard RTMP simple handshake (C0/C1/C2 and S0/S1/S2) verified against FFmpeg loopback interop (~600 LoC and one crate dependency removed).

Non-goals: changing RTMP chunk framing ([kodecs-rtmp-throughput](/quest/m2/kodecs-rtmp-throughput.md)), Enhanced RTMP capability types, or adding RTMPE encryption.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit):

- ✅ Delete Flash Player 9 HMAC-SHA256 handshake generation/parsing, JWPlayer test vectors, and the `rind` dependency in `kodecs-rtmp` (rejected: retaining FP9 HMAC compatibility for EOL Flash Player while already skipping P2 verification).

Steps:

1. **Simplify `kodecs-rtmp/src/handshake/mod.rs`**:
   - Delete `rind::hmac`, `GENUINE_FMS_CONST`, `GENUINE_FP_CONST`, `RANDOM_CRUD`, `ADOBE_VERSION`, `get_digest_for_received_packet`, `get_{server,client}_digest_offset`, `calc_hmac*`, and `PeerType` (which existed solely to pick the FP9 key/offset per `handshake/mod.rs:73-75`).
   - Emit plain RTMP P0 (`version = 3`) + P1 (timestamp 0, 4 zero bytes, 1528 random bytes) and echo the peer's 1536-byte P1 back as P2 (matching the existing simple-handshake branch already used for YouTube and modern peers).
   - Delete the JWPlayer Flash HMAC fixtures/tests (`handshake/mod.rs:441-706`) and replace with concise simple-handshake roundtrip, partial-chunk, bad-version, and leftover-byte tests; update `src/fuzz/handshake.rs` accordingly.
2. **Remove `rind` dependency and stale notes**:
   - Remove `rind` from `kodecs-rtmp/Cargo.toml:26` and refresh `Cargo.lock` (`cargo shear` confirms clean).
   - Note in a follow-up (or ask before editing rules) if `kixel-ai/rind` should be removed from `AGENTS.md`'s Upstreams list once no workspace crate depends on it.
3. **Verify**:
   - Run `nix develop --command just ci` and `nix develop --command just interop` (verifying both client and server RTMP handshakes against FFmpeg).

## Related

- [Remove replaceable dependencies and trim rand, sha1, and proptest in kodecs-srt and kodecs-rtmp](/quest/m2/dep-trim/srt-and-rtmp-deps.md) - also edits `kodecs-rtmp/src/handshake/mod.rs` and `kodecs-rtmp/Cargo.toml`
- [Rewrite kodecs-rtmp chunk deserializer and replace Io::outgoing with zero-copy vectored TX](/quest/m2/kodecs-rtmp-throughput.md) - sibling `kodecs-rtmp` performance work
