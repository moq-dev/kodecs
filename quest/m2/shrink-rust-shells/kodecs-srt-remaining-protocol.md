# [M] Port remaining kodecs-srt connection, handshake, buffer, and packet shells into Rattle

## Goal

Move the remaining non-crypto production Rust logic in `kodecs-srt` outside
[shrink-rust-shells/kodecs-srt](/quest/m2/shrink-rust-shells/kodecs-srt.md) —
`connection/mod.rs` (527 LOC), `connection/config.rs` (152 LOC),
`connection/dial.rs` (129 LOC), `listener/session.rs` (198 LOC),
`protocol/pending_connection/{connect,listen,mod}.rs` (618 LOC),
`protocol/receiver/{arq,buffer,drift,history}.rs` (775 LOC),
`protocol/sender/buffer.rs` (222 LOC), `packet/*` (850 LOC), `options/*`
(276 LOC), `statistics/mod.rs` (205 LOC), `instant.rs` (74 LOC), `rng.rs`
(88 LOC), and `state.rs` (41 LOC) — into `kodecs-srt`'s proven native Rattle
core under `specs/Allows.antt` (`fallible_allocations`), leaving only the
HaiCrypt AES/PBKDF2/HMAC primitives for
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md)
and the thin public API adapter for
[retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md).

Non-goals: replacing HaiCrypt AES/AES-KW/PBKDF2/HMAC primitives (owned by
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md));
porting Rust `klaw` models or fuzz targets (owned by
[rattle-harnesses-and-fuzz](/quest/m3/rattle-harnesses-and-fuzz/README.md));
or breaking `kodecs-srt` public semver.

## Plan

1. **Port connection, pending handshake, and buffer orchestration into `.rt`**:
   - Move `Connection` (`connection/mod.rs`, `config.rs`, `dial.rs`),
     `listener/session.rs`, and `pending_connection/{connect,listen,mod}.rs`
     into `.rt` so connect/listen handshake state machines run end-to-end in
     Rattle.
   - Move remaining `protocol/receiver/{arq,buffer,buffer/payloads,drift,history}.rs`
     and `protocol/sender/buffer.rs` logic into `.rt` with zero panics or
     `.expect()` calls.
2. **Port packet framing, options, timers, and statistics into `.rt`**:
   - Move `packet/{data,control/mod,control/reject,time/span,mod}.rs`,
     `options/{encryption,stream_id,error}.rs`, `settings/*`, `statistics/mod.rs`,
     `instant.rs`, and `state.rs` into `.rt`.
   - Keep `kodecs-srt/specs/Allows.antt` (`fallible_allocations`) certified
     without weakening allowances.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-srt/mir/`
     records.
   - Run `nix develop --command just ci`, `just interop` (`libsrt`),
     `just miri kodecs-srt`, `just semver kodecs-srt`, and
     `just rattle-package kodecs-srt`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just interop`, `just miri kodecs-srt`, `just semver kodecs-srt`, and `just rattle-package kodecs-srt`.

## Required

- [kodecs-srt](/quest/m2/shrink-rust-shells/kodecs-srt.md) - ports `access`, `encryption/stream`, `listener`, and `connection/engine` first

## Related

- [crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md) - replaces HaiCrypt RustCrypto deps with `kixel-ai/rind` / Rattle crypto
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter
