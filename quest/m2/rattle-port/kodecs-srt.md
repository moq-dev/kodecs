# [L] Port kodecs-srt wire framing, ARQ, TSBPD, and connection state machines to native Rattle

## Goal

Port `kodecs-srt`'s pure sans-IO protocol core (data/control packet framing,
loss-list compression, 31-bit modular sequence/message/timestamp arithmetic,
HSv5 handshake & listener SYN-cookie logic, demand-driven sender & receiver ARQ
buffers, TSBPD clock/drift/RTT/timers, and connection engine) to proven
`#![total]` / `#![never_panics]` native Rattle behind a thin Rust shell owning
HaiCrypt crypto primitives and public types, preserving libsrt interop, `klaw`
models, Apache-2.0 `srt-rs` notices, and offline crates.io `.rs` builds.

Non-goals: replacing `kodecs-srt`'s HaiCrypt RustCrypto primitives (`aes`,
`aes-kw`, `ctr`, `hmac`, `pbkdf2`, `sha1`, `zeroize`) or `chacha20` RNG with
unproven custom crypto; implementing the paged O(1) receive ring and fused TX
encryption ([kodecs-srt-zero-copy-ring.md](/quest/m2/kodecs-srt-zero-copy-ring.md)
builds on this port directly in Rattle).

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Let [kodecs-srt-sender-redesign.md](/quest/m1/kodecs-srt-sender-redesign.md)
  land first in `m1` (fixing live
  [#435](https://github.com/moq-dev/kodecs/issues/435),
  [#448](https://github.com/moq-dev/kodecs/issues/448), NAK `DropRequest` DoS,
  `StreamId` 512-byte cap, and unblocking
  [moq-dev/moq#13033](https://github.com/moq-dev/moq/issues/13033) GSO), then
  port the simplified control-only `Output` / demand-driven `poll_transmit`
  architecture directly to native Rattle here before
  [kodecs-srt-zero-copy-ring.md](/quest/m2/kodecs-srt-zero-copy-ring.md).

Implementation:

1. **Port wire framing, modular arithmetic, and handshake/options**:
   - Port `kodecs-srt/src/packet/{data,control/mod,control/srt,control/loss_compression,modular_num,msg_number,seq_number,socket_id,time}.rs`
     and `kodecs-srt/src/options/{srt_version,stream_id,units,encryption}.rs`
     into proven `#![total]` / `#![never_panics]` `.rt` modules enforcing the
     512-byte `StreamId` cap, bounded NAK loss-list decompression, and wrap-safe
     31-bit sequence/message/32-bit microsecond arithmetic in MIR.
2. **Port protocol state machines (HSv5, ARQ, TSBPD, timers, connection engine)**:
   - Port `kodecs-srt/src/protocol/{handshake,pending_connection/*,output,sender/*,receiver/*,time/*}.rs`,
     `kodecs-srt/src/connection/{config,dial,engine/*}.rs`, and
     `kodecs-srt/src/listener/{mod,session,statistics}.rs` into proven `.rt`
     modules building on `kodecs-srt-sender-redesign.md`'s control-only `Output`
     and demand-driven `poll_transmit` (proving bounded control-queue growth,
     zero 10 µs timer spin under `budget == 0`, and bounded buffer memory).
3. **Thin Rust crypto & I/O shell**:
   - Keep HaiCrypt key derivation/wrapping/CTR cipher (`protocol/encryption/*`,
     preserving `zeroize` on keys/passphrases), `chacha20` RNG, `bytes::Bytes`,
     `std::time::Instant`, `tracing`, and public Rust API types in thin Rust
     shell modules guarded with per-module `#[forbid(unsafe_code)]` (replacing
     crate-root `#![forbid(unsafe_code)]` if the isolated generated `mir2rs`
     runtime lives in-crate, per
     [rattle-port/README.md](/quest/m2/rattle-port/README.md)). Update
     `kodecs-srt/README.md` to document the Rattle MIR-proven vs tested boundary
     and preserve `srt-rs`'s `Apache-2.0` notice.
4. **Verification**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux, verify
     `nix develop --command just ci`, all `klaw` state-machine/history models,
     `nix develop --command just interop` against libsrt (5% bidirectional loss
     + encryption), `srt_connection`/`srt_caller` fuzz replay,
     `swole bench -p kodecs-srt --bench connection` (confirming no regression
     ahead of `kodecs-srt-zero-copy-ring.md`), and offline `cargo package`
     without `snek`.

## Hosts

- linux - `just ci`, `just interop`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes shared `snek`, R2 MIR, and offline crates.io `.rs` materialization
- [Demand-driven kodecs-srt sender with bounded bursts and vanished-peer check](/quest/m1/kodecs-srt-sender-redesign.md) - replaces eager media `Output` and `refuse_retransmission` first so this port translates the simplified sender rather than deleted state

## Related

- [Replace kodecs-srt receive VecDeque with an O(1) ring and fuse TX encryption](/quest/m2/kodecs-srt-zero-copy-ring.md) - gated on this port
- [#530](https://github.com/moq-dev/kodecs/issues/530) - separate listener ignored-caller clock issue
