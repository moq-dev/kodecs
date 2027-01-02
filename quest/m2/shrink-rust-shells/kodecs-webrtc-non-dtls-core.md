# [M] Port remaining kodecs-webrtc protocol and session state into Rattle

## Goal

Complete the remaining non-DTLS state migration in `kodecs-webrtc` after the
receiver and packetizer core landed in PR #1048. Move the bounded ICE/STUN/SDP
state, RTP/RTCP and codec validation, and the ICE-to-SRTP session transitions
into `kodecs-webrtc`'s proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only
DTLS (`dimpl`), X.509/P-256 (`identity.rs`), cipher primitives, and byte-level
adapters at the Rust boundary for
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md).

Non-goals: replacing `dimpl` DTLS, `p256`/`x509-cert`, or AES-GCM/AES-CTR/HMAC
ciphers in this quest (owned by
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md));
breaking `kodecs-webrtc` public semver or `wasm32` compilation without
`session`; or regressing WASM size budgets.

## Plan

1. **Move ICE, STUN, SDP, RTP/RTCP, and codec state into `.rt`**:
   - Port the bounded state-machine and validation logic in `ice.rs`
     (credentials, consent timers, candidate pair selection, and `IceMux`
     demuxing), `codec.rs`, `rtp.rs`, `rtcp.rs`, `stun.rs`, and `sdp.rs`.
2. **Move `session.rs`'s ICE-to-SRTP state machine into `.rt`**:
   - Extract `Session`'s peer-connection phase transitions, deadline selection,
     and transmit/input routing (`session.rs`) into `.rt`, calling `dimpl`
     through a narrow DTLS record I/O trait/boundary so swapping `dimpl` for
     native Rattle DTLS in `m3` is a clean drop-in.
3. **Move the fanout ring and the SRTP sender into `.rt`**:
   - Port `SharedRing` / `ViewerCursor` and `srtp.rs`'s sender source and
     control bookkeeping. PR #1048 wrapped them in small exports, which added
     Rust↔Rattle crossings to every packet and slowed fanout and sending, so it
     left both in Rust. Use one call per packet or batch that covers lookup,
     sequence, layout and commit together, and keep the fanout and send
     benchmarks at parity.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-webrtc/mir/` records.
   - Run `nix develop --command just ci` (native + `wasm32`), `just interop`
     (FFmpeg and `str0m`), `just miri kodecs-webrtc`, and
     `just rattle-package kodecs-webrtc`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just interop`, `just miri kodecs-webrtc`, and `just rattle-package kodecs-webrtc`.

## Related

- [crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md) - replaces `dimpl` and RustCrypto with `kixel-ai/rind` + native Rattle DTLS
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter
