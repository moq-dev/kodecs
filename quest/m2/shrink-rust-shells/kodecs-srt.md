# [M] Shrink kodecs-srt Rust shell into proven Rattle cores

## Goal

Move the bulk of `kodecs-srt`'s ~8.4k LoC of unproven handwritten Rust
(`packet/control/mod.rs` ~1,149 LoC, `connection/engine/mod.rs` ~620 LoC,
`connection/mod.rs` ~527 LoC, `packet/control/srt.rs`, `packet/time.rs`, and
remaining handshake/statistics/timer glue) into proven native-Rattle `.rt`
modules, shrinking the Rust shell to thin `bytes::Bytes`, `SocketAddr`,
randomness, keyed SYN cookies, HaiCrypt RustCrypto, and driver API adapters.

Non-goals: porting HaiCrypt AES-CTR / AES-KW / PBKDF2-HMAC-SHA1 crypto out of
the `#[forbid(unsafe_code)]` Rust shell; certifying `kodecs-srt/specs/Allows.antt`
if still blocked on `kixel-ai/rattle#109` (tracked in
[srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md);
if `rattle#109` has already landed, certify new `.rt` modules under
`Allows.antt` too); changing `kodecs-srt`'s public API or SRT wire behavior.

## Plan

1. **Port remaining pure wire and engine state to `.rt`**:
   - Move control-packet parsing/serialization (`packet/control/{mod,srt}.rs`),
     timestamp/wrap math (`packet/time.rs`), and pure connection/handshake/
     congestion/statistics transitions (`connection/{mod,engine/mod}.rs`,
     `protocol/pending_connection/`, `protocol/receiver/`, `protocol/sender/`)
     into `#![total]` / `#![never_panics]` `.rt` modules with `.antt` bounds
     and bounded-memory proofs.
   - Keep `Bytes` packet payload buffers, `SocketAddr`, RNG, keyed listener
     cookies, HaiCrypt crypto, `tracing`, and public Rust driver ergonomics in
     the thin `#[forbid(unsafe_code)]` Rust shell.
   - Preserve `RefUnwindSafe` on all public wrapper types around opaque
     `mir2rs` handles.
2. **Verification**:
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-srt/mir/`
     records, and verify `nix develop --command just ci`,
     `just rattle-package`, all `klaw` models, property tests, lossy-link
     simulator, fuzz replays, `just interop` against `srt-live-transmit` and
     FFmpeg, and `just bench main -- -p kodecs-srt` (recording before/after
     prod Rust LoC and benchmark deltas in PR `## Validation`).

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, `just interop`, and `just bench`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md)
- [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md) - adds `fallible_allocations` `Allows.antt` once `kixel-ai/rattle#109` lands
