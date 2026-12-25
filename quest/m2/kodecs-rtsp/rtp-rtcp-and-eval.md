# [M] Add RTP/RTCP and depacketizers to kodecs-rtsp and evaluate it in moq-rtsp

## Goal

`kodecs-rtsp` turns interleaved RTP/RTCP into H.264, H.265, AAC, and Opus frames
in proven native Rattle, passes an evaluation in `moq-dev/moq`'s `rs/moq-rtsp`
through an uncommitted `[patch.crates-io]` override, and pauses for a maintainer
keep verdict before publishing.

Non-goals: RTP over UDP, reordering, or retransmission; placing streams on a
wall clock or detecting camera restarts (`moq-rtsp` does both from what this
reports); landing the `retina` swap in `moq` (its `quest/0.24/kodecs-rtsp.md`).

## Plan

Follow the epic's shared rules for the proof boundary, crypto, dependency
versions, and release gating.

- **RTP and RTCP framing**: parse the interleaved payloads the session hands
  out.
  - Extend each stream's 32-bit RTP timestamps to 64 bits across wraps, counting
    from its first packet. Frames may step back for B-frame reordering, and a
    clock jump is reported as it is, since `moq-rtsp` ends the session on one.
  - Count lost packets from sequence gaps and report them on the frame they
    precede or damage.
  - Give each frame the caller's receive time for its packets.
- **Video**: H.264 (RFC 6184) and H.265 (RFC 7798) as whole Annex-B access
  units, never partial ones.
  - Keep in-band parameter sets in place, unlike `retina`, whose stripping
    `moq-rtsp` works around (`rs/moq-rtsp/src/client.rs:21-29`).
  - Report packet loss, whether the access unit is a random access point, and
    updates to the out-of-band parameter sets.
  - Bound access unit size, and reject interleaved packetization modes at setup.
- **Audio**: AAC (`mpeg4-generic`, RFC 3640) as raw frames with frame length and
  `AudioSpecificConfig`, and Opus (`audio/opus`, RFC 7587) as one packet per
  payload on its 48 kHz clock.
- **RTCP sender reports**: per stream, the Q32.32 NTP timestamp with its
  extended RTP timestamp, so callers can place streams against each other.
- **Verification**:
  - Prove the `.rt` modules via `snek` on x86-64 Linux.
  - Check RFC payload examples, and compare output with `retina 0.4.22` on
    clean, fragmented, lossy, and hostile packets in an uncommitted harness, so
    `retina` never enters this workspace. Explain each difference, such as the
    kept parameter sets.
  - Fuzz targets for RTP, RTCP, and each depacketizer in
    `.github/workflows/fuzz.yml`, replayed by `tests/fuzz.rs`.
  - The unpacked `.crate` builds and passes tests offline with plain `cargo`
    and no `snek`, and `nix develop --command just ci` passes.
- **Evaluation before publishing** (as in
  [kodecs-flv](/quest/m2/kodecs-flv.md),
  [kodecs-mp4](/quest/m2/kodecs-mp4/README.md), and
  [#550](https://github.com/moq-dev/kodecs/pull/550)): from the draft PR, run
  the checklist in `moq-dev/moq`'s `quest/0.24/kodecs-rtsp.md` with `rs/moq-rtsp`
  moved onto `kodecs-rtsp` through an uncommitted `[patch.crates-io]` override.
  - Run `moq-rtsp`'s unit, integration, and fuzz-seed tests, and compare its
    `rtsp_ingest` benchmark with `retina`.
  - `cargo tree -p moq-rtsp -e normal` shows no duplicate major that RTSP
    brings in. `digest 0.10` stays elsewhere in `moq`'s workspace through
    `object_store`.
  - Report the `moq` diff and results in the draft PR, then pause under PR
    `## Waiting` for a `Maintainer:` keep/revise/drop verdict before merging
    or publishing.
- **On a keep verdict**: land with `release = false` still set, then follow
  `.release-plz.toml`'s first-release procedure (`kodecs-rtsp` is unclaimed on
  crates.io as of 2026-12-25). On a drop verdict, stop and report the findings.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Build the kodecs-rtsp session, SDP, and auth core](/quest/m2/kodecs-rtsp/session-sdp-auth.md) - provides the crate scaffold, RTSP state machine, SDP config extraction, and redacted errors

## Closes

- [#574](https://github.com/moq-dev/kodecs/issues/574)

## Related

- [moq-dev/moq#14059](https://github.com/moq-dev/moq/issues/14059) - replaces `retina` in `moq-rtsp` once this publishes
- [moq-dev/moq#10200](https://github.com/moq-dev/moq/issues/10200) - Opus ingest from RTSP cameras
- [moq-dev/moq#14105](https://github.com/moq-dev/moq/pull/14105) - planned `moq`'s adoption quest and its evaluation checklist
