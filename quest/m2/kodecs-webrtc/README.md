# Build clean-room native-Rattle kodecs-webrtc

## Goal

Build `kodecs-webrtc`, a MoQ-independent, sans-IO WebRTC media protocol crate
written in proven native Rattle (`#![total]`, `#![never_panics]`, zero `unsafe`
in `.rt`, thin `#[forbid(unsafe_code)]` Rust shell for pure-Rust crypto/DTLS
primitives and public API, offline crates.io `.rs` packaging with no `snek`),
designed from day one around a **shared zero-copy pre-SRTP RTP fanout and NACK
ring** so WHIP/WHEP gateways serve *N* viewers from one immutable packetized
payload ring instead of copying *N* × 3,000 packets per viewer.

Non-goals: forking `algesten/str0m` (rejected in
[#555](https://github.com/moq-dev/kodecs/issues/555)); legacy browser P2P
renegotiation bloat, TURN relay servers, or SCTP DataChannels in v1; adding a
speculative `kodecs-rtp` umbrella crate up front (`VISION.md` anti-goal);
linking OpenSSL or any C crypto library; migrating `moq-dev/moq`'s `moq-webrtc`
in this repo (downstream adoption stays in `moq-dev/moq/quest/`).

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Build `kodecs-webrtc` in clean-room native Rattle (`VISION.md` Bet #1's
  sole remaining unstarted protocol) across three sequential `[M]` children
  rather than forking `str0m` or waiting indefinitely on upstream
  `algesten/str0m` for zero-copy shared NACK rings (rejected: reviving `#555`'s
  `str0m` fork; waiting indefinitely on upstream `str0m` while carrying
  per-viewer `N * 3,000` NACK payload copies and post-0.26 workarounds in
  `moq-webrtc`).
- ✅ Scope v1 strictly to sans-IO WHIP/WHEP real-time media (RTP/RTCP/RTX/NACK/
  PLI/FIR/TWCC, H.264/H.265/Opus/VP8/VP9/AV1 packetization, shared pre-SRTP
  fanout ring, STUN, ICE-Lite + ICE connectivity/consent, WHIP/WHEP SDP,
  SRTP/SRTCP, and DTLS-SRTP), keeping SCTP DataChannels and TURN servers out of
  v1 so the crate stays tight, proven, and directly usable for live media
  gateways.
- ✅ Match `kodecs-srt`'s proven trust boundary: prove all wire parsing,
  serialization, replay windows, NACK/RTX ring indexing, ICE state transitions,
  and SDP framing in native Rattle (`.rt` + `specs/Allows.antt`), while
  keeping AES-CM / AES-GCM / HMAC-SHA1 and pure-Rust sans-IO DTLS record crypto
  (zero OpenSSL/C crypto) in the thin `#[forbid(unsafe_code)]` Rust shell.
- ✅ Keep `kodecs-webrtc` self-contained without creating a speculative
  `kodecs-rtp` umbrella crate up front (revisit sharing with `kodecs-rtsp` only
  if real duplication justifies it later, per `VISION.md`).

Shared rules for every child:

- Keep `.rt` modules `#![total]`, `#![never_panics]`, and free of `unsafe`,
  with `specs/Allows.antt` (`no_more` on wire/packet/replay kernels,
  `fallible_allocations` on dynamic SDP/ring builders) from day one.
- Keep all handwritten Rust shell modules under `#[forbid(unsafe_code)]` with
  typed misuse-proof APIs (`NonZero*`, opaque validated handles, poisoned-state
  errors, zero `anyhow`, zero panics on untrusted network bytes).
- Materialize plain `.rs` sources in crates.io archives, add a `[[package]]`
  entry with `release = false` in `.release-plz.toml` (not `publish = false`
  in `Cargo.toml`, because crates.io Trusted Publishing cannot create a new
  crate on first publish), and verify offline `just rattle-package` with no
  `snek` on `PATH`.
- Follow `AGENTS.md`: run `just rattle-prove` on Linux, commit `mir/` records,
  add fuzz targets (auto-discovered by `.github/fuzz-targets.sh`), and keep
  live peer interop tests `#[ignore = "requires ..."]` and failing loudly when
  their prerequisite is missing.

## Related

- [rtp-rtcp-and-fanout](/quest/m2/kodecs-webrtc/rtp-rtcp-and-fanout.md)
- [stun-ice-and-sdp](/quest/m2/kodecs-webrtc/stun-ice-and-sdp.md)
- [srtp-and-session](/quest/m2/kodecs-webrtc/srtp-and-session.md)
- [#555](https://github.com/moq-dev/kodecs/issues/555) - closed `str0m` fork proposal; superseded by this clean-room native-Rattle design
