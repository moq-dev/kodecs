# [M] Retire thin Rust crate-surface shells across all 13 pure Rattle crates via direct mir2rs emission

## Goal

Once `mir2rs` supports Cargo feature-gated export subsets
(`#[cfg(feature = "...")]`) and direct crate-surface emission (`Display`,
`core::error::Error`, doc comments, opaque `PartialEq`/`Debug`, and split
emitted modules — [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934),
[kixel-ai/snek#821](https://github.com/kixel-ai/snek/issues/821),
[kixel-ai/snek#880](https://github.com/kixel-ai/snek/issues/880)), retire all
remaining hand-written Rust wrapper shells (`src/*.rs`) across all 13 pure
crates (`kodecs-aac`, `kodecs-aec`, `kodecs-flv`, `kodecs-h264`, `kodecs-h265`,
`kodecs-mp4`, `kodecs-mpegts`, `kodecs-opus`, `kodecs-rtmp`, `kodecs-rtsp`,
`kodecs-srt`, `kodecs-webrtc`, `kodecs-yuv`), publishing each crate to
crates.io directly from its native `.rt` sources via `snek`/`mir2rs`.

Non-goals: dropping crates.io Rust publishing (every crate continues to build
offline with plain `cargo` and no `snek` via `just rattle-package`); weakening
any `specs/Allows.antt` proof or size budget.

## Plan

1. **Adopt `[rs.features.*]` and direct crate-surface emission in crate `snek.toml`s**:
   - Configure feature-gated `mir2rs` export subsets for `kodecs-h264`
     (syntax-only / `decode` / `encode`), `kodecs-h265` (syntax-only / `decode`
     — so hardware consumers no longer compile 5.1 kLoC of software decoder
     MIR), and `kodecs-webrtc` (core / `session`).
   - Move remaining `Display` / `Error` descriptions, doc comments, and public
     type re-exports into `.rt` across all 13 crates (including the already-thin
     `kodecs-aac`, `kodecs-flv`, and `kodecs-opus` shells, plus `kodecs-yuv`
     once [kodecs-yuv-image-and-scaler](/quest/m2/shrink-rust-shells/kodecs-yuv-image-and-scaler.md)
     lands).
2. **Delete hand-written `src/*.rs` shells across all 13 pure crates**:
   - Replace each crate's hand-written `src/*.rs` with `mir2rs`-generated
     crate-root output (keeping only Cargo manifest metadata + materialized
     `src/generated/` for crates.io), marking the PR `!` if any intentional
     `0.x` API cleanup drops redundant Rust wrapper types (such as `bytes::Bytes`
     vs `Vec<u8>` adapters).
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records.
   - Run `nix develop --command just ci`, `just miri` across all 13 crates,
     `just rattle-package` (offline without `snek`), `just bench-report`, and
     `scripts/bench-size.sh --check-budgets`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri`, `just rattle-package`, and size/speed checks.

## Required

- [kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md) - moves remaining H.264 decoder/syntax logic into `.rt`
- [kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md) - finishes moving H.264 encoder logic into `.rt`
- [kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md) - moves remaining H.265 logic into `.rt`
- [kodecs-mpegts-schedule-and-clock](/quest/m2/shrink-rust-shells/kodecs-mpegts-schedule-and-clock.md) - finishes moving MPEG-TS logic into `.rt`
- [kodecs-rtmp-session-and-io](/quest/m2/shrink-rust-shells/kodecs-rtmp-session-and-io.md) - moves remaining RTMP logic into `.rt`
- [kodecs-srt-remaining-protocol](/quest/m2/shrink-rust-shells/kodecs-srt-remaining-protocol.md) - moves remaining SRT protocol logic into `.rt`
- [kodecs-webrtc-non-dtls-core](/quest/m2/shrink-rust-shells/kodecs-webrtc-non-dtls-core.md) - moves non-DTLS WebRTC logic into `.rt`
- [kodecs-mp4-rtsp-aec-remaining](/quest/m2/shrink-rust-shells/kodecs-mp4-rtsp-aec-remaining.md) - moves remaining MP4/RTSP/AEC logic into `.rt`
- [kodecs-yuv-image-and-scaler](/quest/m2/shrink-rust-shells/kodecs-yuv-image-and-scaler.md) - moves `kodecs-yuv` image validation, row loops, and two-pass scaler into `.rt`
- [crypto-rind-and-rattle-dtls](/quest/m3/retire-rust-shells/crypto-rind-and-rattle-dtls.md) - removes RustCrypto and `dimpl` shells from SRT and WebRTC

## Waiting

- kixel-ai/snek: [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (`mir2rs` Cargo feature-gated export subsets and direct `Display`/`Error`/doc-comment crate emission), [kixel-ai/snek#821](https://github.com/kixel-ai/snek/issues/821) (opaque `PartialEq`/`Debug`), and [kixel-ai/snek#880](https://github.com/kixel-ai/snek/issues/880) (split/shrunk `mir.rs`) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 934 821 880 -R kixel-ai/snek --json state` and `snek.toml`
