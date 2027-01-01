# [M] Port kodecs-webrtc non-DTLS orchestration (ICE, SRTP state, ring, RTP/RTCP, SDP, STUN) into Rattle

## Goal

Move all remaining non-DTLS production Rust logic in `kodecs-webrtc`
(`ice.rs` 437 LOC, `srtp.rs` 401 LOC non-cipher state/replay/key-derivation
wiring, `ring.rs` 246 LOC, `rtcp.rs` 202 LOC, `codec.rs` 185 LOC, `rtp.rs`
159 LOC, `stun.rs` 110 LOC, `sdp.rs` 102 LOC, and the ICE+SRTP state machine
portion of `session.rs` 571 LOC) into `kodecs-webrtc`'s proven native Rattle
core (`#![total]`, `#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in
`.rt`), leaving only DTLS (`dimpl`), X.509/P-256 (`identity.rs`), and cipher
primitives for
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md).

Non-goals: replacing `dimpl` DTLS, `p256`/`x509-cert`, or AES-GCM/AES-CTR/HMAC
ciphers in this quest (owned by
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md));
breaking `kodecs-webrtc` public semver or `wasm32` compilation without
`session`; or regressing WASM size budgets.

## Plan

1. **Move ICE, STUN, SDP, RTP/RTCP, codec, and fanout-ring glue into `.rt`**:
   - Port remaining state-machine and validation logic in `ice.rs`
     (credentials, consent timers, candidate pair selection, `IceMux`
     demuxing), `ring.rs` (`SharedRing` / `ViewerCursor`), `codec.rs`,
     `rtp.rs`, `rtcp.rs`, `stun.rs`, and `sdp.rs` into `.rt`.
   - Port `srtp.rs`'s ROC/replay-window, key-slot, and packet-framing state
     into `.rt`, keeping only the raw AES-CTR/AES-GCM/HMAC-SHA1 cipher calls
     at the boundary until `crypto-rind-and-rattle-dtls` moves them onto
     `kixel-ai/rind` / Rattle crypto.
2. **Move `session.rs`'s ICE-to-SRTP state machine into `.rt`**:
   - Extract `Session`'s peer-connection phase transitions, deadline selection,
     and transmit/input routing (`session.rs`) into `.rt`, calling `dimpl`
     through a narrow DTLS record I/O trait/boundary so swapping `dimpl` for
     native Rattle DTLS in `m3` is a clean drop-in.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-webrtc/mir/` records.
   - Run `nix develop --command just ci` (native + `wasm32`), `just interop`
     (FFmpeg and `str0m`), `just miri kodecs-webrtc`, and
     `just rattle-package kodecs-webrtc`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just interop`, `just miri kodecs-webrtc`, and `just rattle-package kodecs-webrtc`.

## Related

- [kodecs-webrtc-trusted-publisher](/quest/m1/kodecs-webrtc-trusted-publisher.md) - `0.1.0` publish
- [wasm-exec-and-size-budgets-mp4-webrtc](/quest/m2/wasm-exec-and-size-budgets-mp4-webrtc.md) - `wasm32` execution and size budget gate
- [crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md) - replaces `dimpl` and RustCrypto with `kixel-ai/rind` + native Rattle DTLS
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the final thin adapter
