# [M] Shrink kodecs-srt's Rust protocol shell into native Rattle

## Goal

Move the remaining ~4,700 lines of non-trivial SRT protocol logic in
`kodecs-srt`'s Rust shell (`access/mod.rs` ACL parser/formatter,
`protocol/encryption/stream.rs` HaiCrypt key-refresh state machine,
`listener/mod.rs` cookie/refusal/caller orchestration, and
`connection/engine/mod.rs` packet dispatch) into its proven native Rattle core
under `fallible_allocations`, eliminating remaining `.expect()` and
`panic!("packet ordinal exhausted")` paths while keeping AES crypto in the thin
`#[forbid(unsafe_code)]` Rust shell.

Non-goals: moving HaiCrypt AES primitives out of Rust; breaking `kodecs-srt`
public semver.

## Plan

1. **Wait for `srt-fallible-alloc.md` (`rattle#109`)** so `kodecs-srt` already
   has `specs/Allows.antt` (`fallible_allocations`) certified before porting
   more stateful modules into `.rt`, and inherit the `m1` global caller cap and
   ACL/HaiCrypt fuzz tests from
   [srt-listener-global-session-cap](/quest/m1/srt-listener-global-session-cap.md).
2. **Port protocol logic into `kodecs-srt/src/*.rt`**:
   - Port `#!::` `AccessControlList` parsing/formatting (`access/mod.rs`,
     231 LOC).
   - Port HaiCrypt key-refresh state machine, retired-key replay window, and
     key-size/flags validation (`protocol/encryption/stream.rs` + `mod.rs`),
     keeping AES encrypt/decrypt calls at the thin Rust boundary.
   - Port `Listener` cookie/cap/refusal state transitions (`listener/mod.rs`,
     736 LOC) and `Engine` ACK/NAK/KMREQ/DropRequest dispatch
     (`connection/engine/mod.rs`, 717 LOC).
   - Replace `panic!("packet ordinal exhausted")` (`protocol/sender/buffer.rs:53`)
     and replay `.expect(...)` calls (`protocol/receiver/buffer.rs:127, 152`,
     `protocol/sender/buffer.rs:46`, `listener/mod.rs:522`,
     `pending_connection/listen.rs:172`) with proven Rattle invariants or typed
     errors.
3. **Verification**:
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-srt/mir/`
     records, and run `nix develop --command just ci`,
     `just semver kodecs-srt`, `just interop`, and
     `just rattle-package kodecs-srt`.

## Required

- [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md) - establishes `kodecs-srt/specs/Allows.antt` once `rattle#109` lands

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, `just interop`, and `just rattle-package`.

## Related

- [srt-listener-global-session-cap](/quest/m1/srt-listener-global-session-cap.md) - `m1` global caller cap and ACL/HaiCrypt fuzz targets
