# [M] Bootstrap kodecs-webrtc with proven RTP/RTCP, codec packetizers, and shared fanout ring

## Goal

Bootstrap the native-Rattle `kodecs-webrtc` workspace crate and implement its
proven RTP/RTCP wire codec, feedback packets (SR/RR, Generic NACK, PLI/FIR,
TWCC), RTX, media codec packetizers/depacketizers (H.264, H.265, Opus, VP8,
VP9, AV1), and **shared zero-copy pre-SRTP fanout and NACK ring**, so a
publisher packetizes each media frame once into immutable payload buffers and
*N* viewers transmit and retransmit with independent SSRC/sequence headers and
zero per-viewer payload duplication.

Non-goals: STUN, ICE, or SDP (owned by
[stun-ice-and-sdp](/quest/m2/kodecs-webrtc/stun-ice-and-sdp.md)); SRTP/SRTCP
encryption or DTLS-SRTP handshakes (owned by
[srtp-and-session](/quest/m2/kodecs-webrtc/srtp-and-session.md)); sockets,
timers, or async runtimes (strictly sans-IO).

## Plan

1. **Bootstrap `kodecs-webrtc` native-Rattle crate plumbing**:
   - Create `kodecs-webrtc/` with `Cargo.toml`, `snek.toml`, `build.rs`,
     `src/main.rt`, `specs/Allows.antt`, `mir/`, and thin `#[forbid(unsafe_code)]`
     Rust shell modules, wired into root `Cargo.toml`, `.release-plz.toml`
     (adding `[[package]] name = "kodecs-webrtc" release = false` per
     `.release-plz.toml`'s first-publish rule), `README.md`, and `llms.txt`
     (matching `kodecs-rtsp` and `kodecs-mp4` conventions so
     `just rattle-prove`, `just rattle-check`, and offline `just rattle-package`
     work cleanly).
2. **Prove RTP, RTCP, extensions, and RTX wire cores in native Rattle**:
   - RFC 3550 RTP header parse/write (version, padding, CSRC, marker, payload
     type, sequence, timestamp, SSRC) and RFC 8285 one-byte/two-byte header
     extensions (`mid`, `rid`, `abs-send-time`, `transport-cc`).
   - Compound RTCP parser/writer covering SR/RR (RFC 3550), Generic NACK and
     PLI (RFC 4585), FIR (RFC 5104), and Transport-Wide Congestion Control
     feedback (draft-holmer-rmcat-transport-wide-cc-extensions).
   - RFC 4588 RTX encapsulation/decapsulation (`OSN` original sequence number).
   - Certify wire parsing/writing and ring arithmetic `no_more` in
     `specs/Allows.antt`.
3. **Implement proven codec packetizers and depacketizers**:
   - H.264 (RFC 6184: single NAL, STAP-A, FU-A), H.265 (RFC 7798: single NAL,
     AP, FU), Opus (RFC 7587), plus VP8 (RFC 7741), VP9 (draft-ietf-payload-vp9),
     and AV1 (AOM RTP spec) payload descriptors and fragmentation/reassembly
     bounded by MTU and explicit memory caps (no panics on hostile payloads).
4. **Implement the shared zero-copy pre-SRTP fanout & NACK ring**:
   - Proven Rattle ring-buffer indexing, sequence wrap-around, and NACK
     bitmap lookup (`SharedRing` / `ViewerCursor`), paired with immutable
     refcounted payload storage (`bytes::Bytes` or `Arc<[u8]>`) in the thin
     Rust shell so:
     - one rendition keeps one bounded history (e.g. 3,000 video packets) of
       immutable pre-SRTP packetized payloads,
     - each viewer holds only compact per-viewer state (SSRC, RTX SSRC,
       sequence/timestamp offsets, cursor) and stamps its RTP/RTX header into a
       caller-provided scratch buffer on initial send and NACK retransmission
       without copying or mutating shared payloads.
5. **Verification**:
   - Run `just rattle-prove` on Linux, commit `kodecs-webrtc/mir/` records, add
     round-trip property tests, `klaw` history model checks on the shared ring
     and NACK wrap-around edge cases, and fuzz targets for RTP/RTCP/codec
     parsers.
   - Run `nix develop --command just ci` and offline `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Related

- [kodecs-webrtc](/quest/m2/kodecs-webrtc/README.md)
- [stun-ice-and-sdp](/quest/m2/kodecs-webrtc/stun-ice-and-sdp.md)
