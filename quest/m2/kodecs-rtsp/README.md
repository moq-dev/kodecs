# Sans-IO RTSP client and RTP depacketizer (kodecs-rtsp)

## Goal

A proven native Rattle sans-IO `kodecs-rtsp` gives `moq-rtsp` everything it uses
`retina` for, plus Opus, and publishes to crates.io only after `moq`'s keep
verdict, with plain `.rs` materialized in the tarball so downstream builds need
no `snek` and no network.

Non-goals: UDP transport (`moq` only uses TCP-interleaved); depending on MoQ,
`hang`, `kio`, `moq-net`, `tokio`, or `jiff` (the async transport, timeouts,
on-demand teardown policy, and MoQ broadcast/catalog bridging stay in
`moq-dev/moq`'s `rs/moq-rtsp`); publishing before `moq`'s keep verdict.

## Plan

Imported from [#574](https://github.com/moq-dev/kodecs/issues/574), paired with
`moq-dev/moq`'s `quest/0.24/kodecs-rtsp.md`
([moq-dev/moq#14105](https://github.com/moq-dev/moq/pull/14105)).

Settled (2026-12-25, maintainer, `/quest-import` of
[#574](https://github.com/moq-dev/kodecs/issues/574)):

- ✅ Write `kodecs-rtsp` in native Rattle, split into two `[M]` quests behind
  [kodecs-h265 graduation](/quest/m2/kodecs-h265-rattle.md) (rejected: bumping
  `retina`'s dependencies upstream, as `moq-dev/moq#14105` also rejected;
  closing `#574` and keeping `retina` as is; a handwritten Rust exception to
  the Rattle rule from [#575](https://github.com/moq-dev/kodecs/pull/575)).

Weighed in that pick:

- The Rattle rule makes this wait for H.265 graduation.
- `moq` already locks `retina 0.4.22`, which depacketizes Opus, so Opus here
  keeps `moq-rtsp` from losing it in the swap rather than being the reason for
  the swap.
- `RTP-Info` is optional: `moq-rtsp` ignores it today and counts each stream
  from its own first packet.

Shared rules for both quests:

- **Proven core, thin shell**: protocol parsing, state machines, and
  depacketizers are `#![total]` / `#![never_panics]` `.rt` modules with zero
  `unsafe` and `targets = ["host", "asan", "wasm32", "armv7"]` in `snek.toml`.
  The public Rust API shell stays thin under per-module
  `#[forbid(unsafe_code)]`, apart from the isolated generated `mir2rs` runtime.
  `kodecs-rtsp/README.md` states what Rattle proves and what is only tested.
- **Crypto and entropy stay outside the core**: the MD5 and SHA-256 primitives
  for Digest auth live in the Rust shell, as `kodecs-srt`'s crypto does in
  [its Rattle port](/quest/m2/rattle-port/kodecs-srt.md). The caller supplies
  the clock and the auth nonce, so the crate needs no `rand` or `getrandom`.
- **No duplicate majors in `moq-rtsp`'s tree**: use the versions `moq-rtsp`
  keeps once `retina` leaves: `base64 0.23`, `bytes 1`, and `md-5 0.11` /
  `sha2 0.11` on `digest 0.11` (the generation `kodecs-srt`'s `sha1 0.11` uses).
- **Unpublished until the verdict**: `kodecs-rtsp` has a `release = false`
  entry in `.release-plz.toml` (not `publish = false` in `Cargo.toml`, which
  also blocks the manual first publish), and follows that file's first-release
  procedure only after `moq`'s keep verdict.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes the shared `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs` materialization

## Related

- [moq-dev/moq#14059](https://github.com/moq-dev/moq/issues/14059) - replaces `retina` in `moq-rtsp` once this publishes
- [moq-dev/moq#10200](https://github.com/moq-dev/moq/issues/10200) - Opus ingest from RTSP cameras
- [Extract sans-IO kodecs-flv](/quest/m2/kodecs-flv.md) - sibling native Rattle crate with the same pre-publish evaluation
- [kodecs-mp4](/quest/m2/kodecs-mp4/README.md) - sibling native Rattle crate with the same pre-publish evaluation
