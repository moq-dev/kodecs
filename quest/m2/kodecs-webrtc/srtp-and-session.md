# [M] Add proven SRTP/SRTCP, DTLS-SRTP sans-IO session, and live interop to kodecs-webrtc

## Goal

Complete `kodecs-webrtc` v1 by adding proven native-Rattle SRTP/SRTCP key
derivation scheduling, 48-bit index/ROC estimation, replay protection, and
RFC 7983 first-byte demux (`STUN`/`DTLS`/`RTP`/`RTCP`), wired together with a
pure-Rust sans-IO DTLS-SRTP handshake layer and the shared-fanout RTP/RTCP
session driver, verified by RFC 3711/7714 test vectors, `klaw` model checks,
fuzzing, and live loopback WebRTC interop.

Non-goals: linking OpenSSL or any C crypto library; SCTP DataChannels or TURN
servers; migrating `moq-dev/moq`'s `moq-webrtc` in this repo (downstream PR
after `kodecs-webrtc` publishes).

## Plan

1. **Proven native-Rattle SRTP/SRTCP core (RFC 3711 / RFC 7714)**:
   - Implement SRTP/SRTCP key-derivation label/IV math, 48-bit packet index and
     rollover counter (ROC) estimation, 64-bit+ sliding replay-protection
     bitmask, MKI/auth-tag boundary slicing, and RFC 7983 first-byte packet
     demultiplexing in `#![total]` / `#![never_panics]` `.rt` modules certified
     `no_more` in `kodecs-webrtc/specs/Allows.antt`.
   - Delegate `AEAD_AES_128_GCM` (RFC 7714) and `AES_CM_128_HMAC_SHA1_80`
     (RFC 3711) cipher/MAC primitives to pure-Rust crypto in the thin
     `#[forbid(unsafe_code)]` Rust shell (matching `kodecs-srt`'s HaiCrypt
     boundary), sealing shared pre-SRTP fanout payloads into a reusable
     caller/session scratch buffer with zero heap allocation per packet.
   - Verify bit-for-bit against RFC 3711 and RFC 7714 test vectors.
2. **Sans-IO DTLS-SRTP handshake and unified `Session`**:
   - Integrate a pure-Rust sans-IO DTLS 1.2/1.3 engine supporting RFC 5764
     `use_srtp` key export and SHA-256 certificate fingerprint verification
     with zero C/assembly crypto dependencies: if using `dimpl`, require
     `default-features = false, features = ["rust-crypto"]` (since `dimpl`'s
     defaults pull in `aws-lc-rs` and `rcgen` C/asm) and accept caller-supplied
     DER certificate/private-key pairs or generate self-signed P-256 DER certs
     with pure-Rust crypto (`p256`/`der`/`x509-cert` — not `rcgen`'s default
     `aws-lc-rs`); verify `cargo tree -p kodecs-webrtc` contains no
     `aws-lc-rs`, `openssl-sys`, or `ring` C/asm crates.
   - Unify RFC 7983 demux, STUN/ICE connectivity + consent, DTLS-SRTP
     handshaking, RTCP feedback (NACK/PLI/FIR/TWCC), and shared-ring RTP
     transmit/receive into a misuse-proof sans-IO `Session` API (explicit
     poll/handle-input/handle-timeout cycle, poisoned-on-fatal-error semantics,
     deterministic monotonic clock, zero hidden threads or sockets).
   - Document the exact trust boundary in `kodecs-webrtc/README.md` (Rattle
     MIR proofs vs thin pure-Rust crypto/DTLS shell).
3. **Verification and interop**:
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-webrtc/mir/`
     records, and add `klaw` model checks covering SRTP replay/ROC rollover and
     DTLS-after-ICE session transitions, plus fuzz targets for SRTP/demux.
   - Add `#[ignore = "requires ..."]` loopback interop tests exercising a full
     WHIP/WHEP-style ICE + DTLS-SRTP + H.264/Opus + NACK retransmission session
     against an independent peer (e.g., `str0m` dev-dependency or FFmpeg/
     Chromium in `just interop`) and benchmark 1 / 16 / 128 / 1,000-viewer
     shared-fanout memory and CPU overhead.
   - Run `nix develop --command just ci` and offline `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and loopback interop tests.

## Required

- [stun-ice-and-sdp](/quest/m2/kodecs-webrtc/stun-ice-and-sdp.md) - supplies proven STUN, ICE, and WHIP/WHEP SDP cores on top of `rtp-rtcp-and-fanout.md`

## Related

- [kodecs-webrtc](/quest/m2/kodecs-webrtc/README.md)
- [rtp-rtcp-and-fanout](/quest/m2/kodecs-webrtc/rtp-rtcp-and-fanout.md)
