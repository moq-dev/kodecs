# kodecs-webrtc

`kodecs-webrtc` serves and receives browser media without doing any I/O. It reads and
writes WHIP and WHEP descriptions, keeps an ICE path to each peer, agrees on keys over
DTLS, and encrypts RTP and RTCP. It also packetizes common browser codecs, and fans out
one immutable payload history to independent viewers. Callers own sockets, clocks,
scheduling and the randomness for ICE.

## Session

With the `session` feature, a `Session` is one peer's whole connection:

1. Exchange descriptions, with the `fingerprint` of a `DtlsIdentity` in yours. One
   identity can serve every session.
2. Create a `Session` from an `IceConfig`, the identity, the agreed `setup` and the peer's
   fingerprint. Draw fresh bytes from the system's random numbers for the ICE credentials
   and for the `secret` of each agent. A peer that can predict the secret can prove an
   address it does not have, and aim your media at someone else.
3. Pass each datagram to `handle_input`, which returns the media in it. Then call
   `poll_transmit` until it returns `None`, and again when `deadline` passes.
4. Once `state` is `Connected`, call `send` with the shared history and this viewer's
   cursor, `send_rtp` for other packets, and `send_rtcp` for reports.

A session never falls back: a certificate that is not the signaled one, a peer that agrees
on no SRTP profile, or a path that loses consent ends it with a `SessionFailure`. A bad
datagram is only `Dropped`, except that DTLS errors end the session. DTLS is read only
from an address that ICE has proven.

The feature is off by default. It adds an elliptic curve and X.509 stack, and it reads the
system's random numbers, which `wasm32-unknown-unknown` has none of.

## SRTP

`SrtpSender` and `SrtpReceiver` work without the feature, for keys from elsewhere. They
implement the two profiles that browsers agree on, `AEAD_AES_128_GCM` (RFC 7714) and
`AES128_CM_SHA1_80` (RFC 3711).

- A sequence number seals one packet only, as a second one would repeat its nonce. Send a
  lost packet again with `retransmit`, which uses RTX. An RTX stream needs its own SSRC.
- Start each stream at a `first_sequence` below 32768. If the first packets are lost, a
  receiver cannot tell that a higher number has wrapped since.
- A receiver refuses replays, and limits how many sources a peer can add.
- Each viewer has its own key. First sends and AES-CM retransmits encrypt straight from
  the shared history into each viewer's output buffer (GCM retransmits stage the 2-byte
  OSN and payload into the output buffer first because `AesGcm` takes one contiguous
  slice). On one Neoverse core that takes about 0.52 µs for 1160 bytes with GCM and
  0.90 µs with AES-CM, and as long per viewer for 1,000 viewers as for one.
  `benches/fanout.rs` measures it.

## Signaling

- `parse_offer`, `write_answer` and their opposites handle SDP with one BUNDLE
  transport and `rtcp-mux`. A malformed or contradictory description fails with an
  `SdpError`, and an answer has to match its offer.
- `IceAgent` checks, nominates and keeps consent on one component, as a lite server or
  a full agent in either role. Send media only to `selected`, and take it only from a
  `proven` address.
- `IceMux` finds the session for each datagram on a shared port, by username fragment,
  transaction or source address.
- `StunMessage` and `write_stun` are the Binding messages underneath.

A lite agent also checks the source of each authenticated request, at most twice, before
it sends media there. A signature does not prove an address, so without this a peer could
aim a stream at someone else. Peers have to answer these checks, as RFC 8445 requires of
any full agent. FFmpeg 9.0 does not when it publishes with `-whip_flags dtls_active`, so
use its default mode.

TURN, trickled candidates, ICE restarts, link-local addresses, data channels and SRTP key
renewal are out of scope.

## Trust

The wire formats, ring and viewer state, ICE credentials/agent/mux routing, SDP grammar,
packet demultiplexing, codec packetizer/depacketizer state, SRTP layout, sender/receiver
bookkeeping, packet index, nonce and replay window, and the ICE-to-SRTP session state
machine are native Rattle with checked MIR records, proven to end and never panic. STUN,
RTP, RTCP, codec state, ring state, and session transitions never allocate. SRTP reports a
failed allocation when a new source is first admitted, then has an allocation-free steady
state. SDP reports a failed allocation.

The Rust shell has no `unsafe` code. It supplies owned buffers, the `bytes::Bytes`
reference-counted payload storage, the mux's address index, and the narrow DTLS/cipher
adapters.

The cryptography is not proven here. AES, GCM and HMAC-SHA1 come from the pure-Rust
RustCrypto crates, certificates from `p256` and `x509-cert`, and the DTLS 1.2 and 1.3
handshake from `dimpl` with its RustCrypto backend. No C or assembly library is linked.
The tests check SRTP against the vectors of RFC 3711 and RFC 7714.
