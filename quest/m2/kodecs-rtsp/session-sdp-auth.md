# [M] Build the kodecs-rtsp session, SDP, and auth core

## Goal

A native Rattle `kodecs-rtsp` crate (`release = false` in `.release-plz.toml`)
drives an RTSP 1.0 TCP-interleaved client session without I/O: a bounded state
machine, Basic and Digest auth, an SDP parser, and errors that never leak
credentials, behind a thin Rust API shell.

Non-goals: parsing RTP or RTCP, or depacketizing media (the epic's next quest);
UDP transport; dialing, redirects, reconnects, or timeouts; publishing to
crates.io.

## Plan

Follow the epic's shared rules for the proof boundary, crypto, dependency
versions, and release gating.

- **Scaffold**: add `kodecs-rtsp` to the root `Cargo.toml` (`members` and
  `default-members`) with the workspace's `edition`, `license`, `repository`,
  `rust-version`, and `lints`, and a `release = false` `[[package]]` entry in
  `.release-plz.toml`.
- **RTSP 1.0 client state machine**: `DESCRIBE`, `SETUP`, `PLAY`, keepalive
  within the server's `Session` timeout, and `TEARDOWN`. The caller feeds
  received bytes and the current time, and takes bytes to send, events, and the
  next deadline.
  - `SETUP` negotiates only interleaved RTP/RTCP over TCP (RFC 2326 §10.12).
    Split `$` frames from RTSP responses wherever they interleave, and hand
    out each payload with its stream and channel, still unparsed.
  - Expose `PLAY`'s `RTP-Info` origins when present; their absence is not an
    error.
  - Every request, credentials included, goes out on the caller's one
    connection, so a hostile `Content-Base` or control URL cannot choose where
    credentials are sent. A redirect is an error carrying its status code.
- **Basic and Digest auth** (RFC 7617, and RFC 7616 with RFC 2617 servers that
  send no `qop`): MD5 and SHA-256 stay in the Rust shell, the caller supplies
  the client nonce, and a `stale` challenge retries once with the new server
  nonce.
- **SDP** (session, media, `rtpmap`, `fmtp`, and control URLs): extract `H264`
  SPS/PPS, `H265` VPS/SPS/PPS, `mpeg4-generic` `AudioSpecificConfig`, and `opus`
  parameters.
  - List a well-formed stream with an unsupported encoding by its media and
    encoding name instead of failing the session: `moq-rtsp` skips those with a
    warning and names them when nothing is playable
    (`rs/moq-rtsp/src/client.rs:341`).
  - Bound every allocation a peer controls (header count and size, body
    length, stream count, parameter sets) and fail with an error past the
    bound or on malformed input.
- **Redacted errors by construction**: errors carry typed fields such as the
  RTSP status code, so a caller can tell `401`/`403` auth failures apart, and
  never credentials, URL queries, raw SDP, or hex dumps. `Debug` on credentials
  is redacted too. This replaces the text scrubbing `moq-rtsp` does on
  `retina`'s messages (`rs/moq-rtsp/src/error.rs:49-97`).
- **Verification**:
  - Prove the `.rt` modules via `snek` on x86-64 Linux.
  - Unit and property tests on hostile, truncated, and arbitrarily split input,
    the RFC 7616 and RFC 2617 Digest examples, and tests that no secret planted
    in a URL, header, or SDP body reaches an error's `Display` or `Debug`.
  - Fuzz targets for the RTSP response, SDP, and auth challenge parsers in
    `.github/workflows/fuzz.yml`, replayed by `tests/fuzz.rs`.
  - The unpacked `.crate` builds and passes tests offline with plain `cargo`
    and no `snek`, and `nix develop --command just ci` passes.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Related

- [#574](https://github.com/moq-dev/kodecs/issues/574) - part 1 of 2 (closes in the RTP/RTCP and `moq` evaluation quest)
