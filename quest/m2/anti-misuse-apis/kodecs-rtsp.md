# [S] Type RTSP RTP/RTCP events, poison Depacketizer on error, and enforce monotonic clocks

## Goal

Eliminate four caller misuse traps in `kodecs-rtsp` before `moq-dev/moq`
replaces `retina` with it: manual `channel: u8` RTP-vs-RTCP dispatch on
`Event::Frame`, unpoisoned reuse of a broken `Depacketizer` after an error
(contradicting its `Discard on error` doc), constructing `Depacketizer` from an
unsupported or un-setup `Stream`, and passing non-monotonic `Duration` values to
`Session`.

Non-goals: adding UDP transport, RTSP server mode, or new RTP payload formats.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Emit typed `Event::Rtp { stream, payload }` and `Event::Rtcp { stream, payload }`
  directly from `Session::receive`** (removing the raw `channel: u8` field from
  media frame events and `rtp`/`rtcp` channel-lookup boilerplate from callers),
  since `Session` already owns the negotiated interleaved channel map
  (rejected: keeping `Event::Frame { stream, channel: u8, payload }` and asking
  every caller to match `channel` against `Event::Setup { rtp, rtcp }`).
- ✅ **Poison `Depacketizer` fail-closed on any error (`failed: bool` returning
  `Err(Error::State)` thereafter)**, matching `Session`'s fail-closed contract
  and closing the gap where `rtp.rt` mutates `clock`/`loss`/`damage` before
  returning `Err` while `media.rs` previously left `Depacketizer` callable
  (rejected: relying on the `Discard on error` doc comment alone).
- ✅ **Make `Depacketizer::new` accept only a validated, supported track handle
  (`SupportedStream` / `TrackConfig` yielded by `Event::Setup` or
  `Stream::supported() -> Option<TrackConfig>`)** instead of any public-field
  `Stream` (which can carry `Codec::Unsupported`, zero `clock_rate`, or mutated
  `fmtp`), and keep `Stream`'s negotiated fields read-only or separate from
  unsupported entries (rejected: accepting `&Stream` and failing at runtime with
  `Error::Sdp`).
- ✅ **Enforce a monotonic clock on `Session`** via a dedicated `Instant`
  newtype (`Instant::from_elapsed(Duration)`, matching `kodecs-srt::Instant`)
  and clamping/rejecting backward timestamps inside `Session` so keepalive
  deadlines (`session.rt:219, 333`) can never break on clock skew (rejected:
  continuing to accept bare `Duration` without monotonicity tracking).

### Implementation steps

1. **Typed events, monotonic clock, and validated `Depacketizer` (`kodecs-rtsp/src/{lib,client,media}.rs`)**:
   - Add `Instant::from_elapsed(Duration)` (mirroring `kodecs-srt::Instant`) and
     track `last: Instant` on `Session` (clamping `now = self.last.max(now)` as
     `kodecs-srt::Connection::advance` does, or rejecting regressions
     consistently) in `transmit`, `receive`, and `deadline -> Option<Instant>`.
   - Record the `(rtp, rtcp)` interleaved channel pairs inside `Session` when
     `Signal::Setup` fires and emit `Event::Rtp { stream, payload }` /
     `Event::Rtcp { stream, payload }` instead of `Event::Frame { stream, channel, payload }`.
   - Expose a validated `Track` (carried directly in `Event::Setup { stream, track }`
     as well as `Stream::track() -> Option<Track>`) carrying only supported
     codecs (`H264`, `H265`, `Aac`, `Opus`—never `Unsupported`) and negotiated
     parameters so `Depacketizer::new(&track, max_bytes)` cannot be given an
     unsupported stream (keep `max_bytes: NonZeroUsize` too so zero-budget
     errors disappear at compile time).
   - Add `failed: bool` fail-closed poisoning to `Depacketizer::rtp` and
     `Depacketizer::rtcp` (set `failed = true` before calling `self.core`, clear
     only on `Ok`, matching `Session::receive`).

2. **Tests, fuzzers, docs, and verification**:
   - Add unit tests proving a `Depacketizer` error poisons subsequent `rtp` and
     `rtcp` calls with `Error::State`, that `Session` separates `Event::Rtp` and
     `Event::Rtcp` cleanly, and `compile_fail` / type tests showing unsupported
     streams cannot construct `Depacketizer`.
   - Update `kodecs-rtsp/src/test.rs`, `kodecs-rtsp/fuzz/`,
     `kodecs-rtsp/README.md`, and root `llms.txt`.
   - If any `.rt` file changes, run `just rattle-prove` on Linux and commit
     updated `kodecs-rtsp/mir/` records.
   - Land with a `feat(kodecs-rtsp)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown` check, unit tests, and doctests).

## Hosts

- linux - `just ci` and `just rattle-prove` (if `.rt` changes) run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
