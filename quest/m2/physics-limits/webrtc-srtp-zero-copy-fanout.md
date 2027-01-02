# [S] Push kodecs-webrtc SRTP fanout to single-pass zero-clone encryption at AES-NI/DRAM limits

## Goal

Eliminate the double-pass payload copy and per-packet crypto state clones in
`kodecs-webrtc`'s viewer fanout path (`kodecs-webrtc/src/srtp.rs:124-137,
225-248, 285-296`) — encrypting directly from `SharedRing` into `out` via
out-of-place `InOutBuf` (halving payload memory traffic per viewer), avoiding
per-packet `Aes128Enc` (176B) and `Hmac<Sha1>` (2×96B) clones in `Cipher::Cm`,
and replacing the linear `self.sources.iter().position(...)` scan with a
fast-path last-SSRC check — pushing `kodecs-webrtc --bench fanout` Gbps and
Mpps toward the hardware AES-NI / DRAM bandwidth ceiling.

Non-goals: changing RFC 3711 / RFC 7714 wire formats, weakening constant-time
tag verification, breaking OOM-atomic rollback on errors, or migrating SRTP
crypto into Rattle (owned by
[crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md)).

## Plan

1. **Compute hardware ceiling & profile `benches/fanout.rs`**:
   - Measure baseline `kodecs-webrtc --bench fanout` throughput (Gbps & Mpps)
     for both `AES-128-GCM` and `AES-CM-128-HMAC-SHA1-80` across 1..N viewers
     and compare against raw `SharedRing` memcpy bandwidth and hardware
     AES-NI/SHA-NI ceiling.
2. **Single-pass out-of-place fanout encryption (`kodecs-webrtc/src/srtp.rs:110-140, 275-305`)**:
   - In `SrtpSender::send` and `SrtpSender::retransmit`, instead of copying the
     payload from `SharedRing` into `out` (`append(out, start, payload)`) and
     then encrypting `out` in-place (`protect_rtp`), write only the RTP header
     (and OSN for RTX) + MKI to `out` and pass `InOutBuf::new(payload,
     &mut out[start..end])` directly to `encrypt_inout_detached` (GCM) and
     `apply_keystream_b2b` (CM), touching the payload once instead of twice.
   - Preserve the exact error contract: if layout/sequence/allocation fails,
     return `Err` without advancing `viewer` or mutating `self.sources`.
3. **Eliminate per-packet cipher/MAC clones and linear SSRC scan (`srtp.rs:124-137, 179-187, 228`)**:
   - In `Cipher::Cm`, stop cloning `Aes128Enc` (176B key schedule) on every
     packet (`Ctr32BE::from_core` / borrowing `&Aes128Enc` or reusable cipher
     reference) and minimize `Hmac<Sha1>` state-copy cost on the hot path.
   - Cache the most recently used `(ssrc, index)` slot (or move-to-front /
     small inline check) so single-SSRC and dual-SSRC (media + RTX) senders
     hit in 1 comparison instead of scanning `self.sources: Vec<(u32, u64)>`.
4. **Verification**:
   - Verify all RFC 3711 / RFC 7714 SRTP/SRTCP vectors, `SharedRing` fanout
     tests, and `just interop` (str0m/FFmpeg).
   - Record ≥5 alternating gated A/B trials on `kodecs-webrtc --bench fanout`
     (Gbps, Mpps, ns/packet vs AES-NI/DRAM ceiling) in PR `## Validation`.
   - Run `nix develop --command just ci` and
     `just rattle-package kodecs-webrtc`.

## Hosts

- linux - run `swole sim`/`swole bench` on `kodecs-webrtc --bench fanout`, `just interop`, `just ci`, and `just rattle-package kodecs-webrtc`.

## Related

- [crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md) - future Rattle/`rind` crypto migration
- [kixel-ai/snek#947](https://github.com/kixel-ai/snek/issues/947) - `mir2rs` runtime-detected hardware AES
