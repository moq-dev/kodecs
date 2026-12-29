# [M] Add proven STUN, ICE-Lite/ICE state machine, and WHIP/WHEP SDP to kodecs-webrtc

## Goal

Add proven native-Rattle STUN wire framing (RFC 5389), ICE-Lite and ICE
connectivity/consent freshness state machines (RFC 8445 / RFC 7675), and
WHIP/WHEP SDP offer/answer parsing and serialization (RFC 8866 / RFC 8843) to
`kodecs-webrtc`, keeping all untrusted network parsing and peer-mux state
machines `#![total]`, `#![never_panics]`, and OOM-safe.

Non-goals: TURN relay allocation/servers, legacy trickle/renegotiation browser
edge cases outside WHIP/WHEP, or SRTP/DTLS encryption (owned by
[srtp-and-session](/quest/m2/kodecs-webrtc/srtp-and-session.md)).

## Plan

1. **Proven native-Rattle STUN wire codec (RFC 5389 / RFC 8445)**:
   - Parse and serialize STUN Binding Request / Success Response / Error
     Response with magic cookie validation, transaction IDs, `XOR-MAPPED-ADDRESS`
     (IPv4 and IPv6), `USERNAME`, `PRIORITY`, `USE-CANDIDATE`,
     `ICE-CONTROLLING`, `ICE-CONTROLLED`, `MESSAGE-INTEGRITY` (delegating
     HMAC-SHA1 computation to pure-Rust crypto in the thin `#[forbid(unsafe_code)]`
     shell), and `FINGERPRINT` (CRC-32 using proven Rattle `carryless_mul` or
     table lookup, benchmarked).
   - Certify STUN wire parse/write `no_more` in `kodecs-webrtc/specs/Allows.antt`
     and verify against RFC 5769 test vectors.
2. **Proven native-Rattle ICE-Lite and ICE agent state machine**:
   - Support both ICE-Lite server mode (WHEP/WHIP gateway, single-port
     multi-peer demux by `USERNAME` ufrag and remote address) and ICE
     controlling/controlled client connectivity checks, nomination, and
     RFC 7675 consent freshness timeouts driven by caller-supplied monotonic
     timestamps.
   - Incorporate bounded pending-check/candidate windows and hostile-packet
     memory caps (informed by `moq-dev/moq`'s `rs/moq-webrtc/src/ice/` mux
     invariants) proven in Rattle and checked with `klaw` state-machine models.
3. **Proven native-Rattle WHIP/WHEP SDP offer/answer**:
   - Parse and emit minimal, RFC-compliant WHIP/WHEP SDP supporting BUNDLE
     (RFC 8843), `rtcp-mux` (RFC 5761), `ice-ufrag`/`ice-pwd`/`ice-options`,
     `fingerprint:sha-256`, `setup:actpass/active/passive`, media sections
     (`audio`/`video`), `mid`, `extmap`, `rtpmap`/`fmtp`/`rtcp-fb` (NACK, PLI,
     FIR, transport-cc), RTX `apt`, `sendonly`/`recvonly`/`sendrecv`, and host
     candidates.
   - Reject malformed, oversized, or contradictory SDP loudly with typed errors
     (never silent guessing), certified `fallible_allocations` in
     `specs/Allows.antt`.
4. **Verification**:
   - Run `just rattle-prove` on Linux, commit refreshed `kodecs-webrtc/mir/`
     records, add RFC 5769 STUN vector tests, SDP round-trip + real Chrome/
     Firefox/Safari WHIP/WHEP offer fixtures, `klaw` ICE state-machine model
     tests, and fuzz targets for STUN and SDP parsers.
   - Run `nix develop --command just ci` and offline `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Required

- [rtp-rtcp-and-fanout](/quest/m2/kodecs-webrtc/rtp-rtcp-and-fanout.md) - bootstraps the `kodecs-webrtc` native-Rattle crate and shared workspace plumbing

## Related

- [kodecs-webrtc](/quest/m2/kodecs-webrtc/README.md)
- [srtp-and-session](/quest/m2/kodecs-webrtc/srtp-and-session.md)
