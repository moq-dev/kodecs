# [M] Replace RustCrypto and dimpl in kodecs-srt and kodecs-webrtc with native Rattle DTLS/SRTP/HaiCrypt over kixel-ai/rind

## Goal

Eliminate all third-party Rust cryptography and DTLS crate dependencies
(`aes`, `aes-gcm`, `aes-kw`, `ctr`, `chacha20`, `cipher`, `hmac`, `pbkdf2`,
`sha1`, `sha2`, `p256`, `x509-cert`, `dimpl`, `zeroize`) from `kodecs-srt` and
`kodecs-webrtc` by implementing HaiCrypt key-wrap/CTR orchestration, SRTP
key-derivation/AEAD framing, self-signed X.509 certificate fingerprinting, and
sans-IO DTLS 1.2 handshake/record state machines in native Rattle calling
`kixel-ai/rind` (the sole Lean-proved assembly crypto repository staying in
Rust) and/or Rattle's proven `crypto-simd-and-zeroize-mir-ops`
([kixel-ai/snek#596](https://github.com/kixel-ai/snek/issues/596)).

Non-goals: writing unproved hand-rolled constant-time assembly or ECDSA/P-256
math in `.rt` (delegate cryptographic primitives to Lean-proved `kixel-ai/rind`
or proved Rattle crypto intrinsics); adding general TLS/PKI certificate chain
verification (WebRTC verifies DTLS certificate fingerprints from SDP).

## Plan

1. **Split portable SRTP/HaiCrypt symmetric crypto (`wasm32` + 32-bit + native) from native-only DTLS P-256 (`kixel-ai/rind`)**:
   - **SRTP & HaiCrypt symmetric primitives (`wasm32`, 32-bit, and native):**
     `kodecs-webrtc` supports SRTP (all features except `session`/DTLS) on
     `wasm32-unknown-unknown` (`README.md`). Implement AES-128/192/256-CTR,
     AES-GCM, AES-KW, HMAC-SHA1/SHA-256, and PBKDF2-HMAC-SHA1 in portable
     native Rattle using Rattle's `crypto-simd-and-zeroize-mir-ops`
     ([kixel-ai/snek#596](https://github.com/kixel-ai/snek/issues/596)) —
     lowering to hardware AES-NI / ARMv8-AES / SHA on 64-bit native targets
     and proved portable scalar/SIMD on `wasm32` and 32-bit targets (never
     linking native-only `kixel-ai/rind` assembly into `wasm32`), with
     `zeroize_bytes` on drop.
   - **DTLS 1.2 P-256 ECDHE/ECDSA (`session` feature, native targets only):**
     Bind `kixel-ai/rind`'s Lean-proved P-256 ECDHE/ECDSA (and optional native
     AES-GCM/SHA fast path) via `mir2rs` `[foreign]`
     ([kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932)) with
     explicit `imports.axioms` and `zeroize_bytes` key wiping.
2. **Migrate `kodecs-srt` HaiCrypt (`protocol/encryption/key.rs`, `stream.rs`)**:
   - Move `KeyMaterial`, PBKDF2 KEK derivation, AES-KW key wrap/unwrap, and
     AES-CTR packet encryption/decryption into `kodecs-srt`'s `.rt` core,
     deleting all RustCrypto dependencies from `kodecs-srt/Cargo.toml`.
3. **Migrate `kodecs-webrtc` SRTP, X.509 identity, and DTLS 1.2 (`srtp.rs`, `identity.rs`, `session.rs`)**:
   - Move SRTP AES-CM/AES-GCM/HMAC-SHA1 protection (portable across native and
     `wasm32`), self-signed P-256 X.509 DER generation + SHA-256 fingerprint
     formatting (`identity.rs`), and the sans-IO DTLS 1.2 handshake/record
     layer (`session.rs`) into `kodecs-webrtc`'s `.rt` core, deleting `dimpl`,
     `p256`, `x509-cert`, and RustCrypto from `kodecs-webrtc/Cargo.toml`.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records.
   - Run `nix develop --command just ci` (including `wasm32-unknown-unknown`
     build and executed Node `wasm32` SRTP parity checks for `kodecs-webrtc`),
     `just interop` (`libsrt`, FFmpeg, and `str0m` DTLS-SRTP handshakes),
     `just miri kodecs-srt`, `just miri kodecs-webrtc` (64-bit and 32-bit
     `armv7`), and `just rattle-package kodecs-srt kodecs-webrtc`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just interop`, `just miri`, and `just rattle-package`.

## Required

- [kodecs-srt-remaining-protocol](/quest/m2/shrink-rust-shells/kodecs-srt-remaining-protocol.md) - moves SRT protocol orchestration into `.rt` first
- [kodecs-webrtc-non-dtls-core](/quest/m2/shrink-rust-shells/kodecs-webrtc-non-dtls-core.md) - isolates DTLS/SRTP behind a narrow boundary first

## Waiting

- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` support for linking `kixel-ai/rind` C/staticlib primitives) and [kixel-ai/snek#596](https://github.com/kixel-ai/snek/issues/596) (AES/SHA/zeroize MIR lowering) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 932 596 -R kixel-ai/snek --json state` and `snek.toml`
