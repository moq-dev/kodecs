# [M] Port remaining Rust logic in kodecs-mp4, kodecs-rtsp, and kodecs-aec into Rattle

## Goal

Move the remaining production Rust logic in `kodecs-mp4` (`mp4.rs` 549 LOC,
`inspect.rs` 367 LOC, `fmp4/{mod,demux,init,text}.rs` 649 LOC,
`mp4/recording.rs` 181 LOC, `writer.rs` 85 LOC, `tables.rs` 68 LOC, `boxes.rs`
50 LOC), `kodecs-rtsp` (`client.rs` 506 LOC, `media.rs` 157 LOC, `auth.rs`
107 LOC — eliminating `base64`, `md-5`, and `sha2` Rust deps), and `kodecs-aec`
(`dsp.rs` 792 LOC plane validation and multi-stage pipeline orchestration) into
their proven native Rattle cores (`#![total]`, `#![never_panics]`,
`specs/Allows.antt`, zero `unsafe` in `.rt`), reducing all three crates (along
with already-thin `kodecs-aac`, `kodecs-flv`, `kodecs-opus`, and `kodecs-yuv`)
to minimal `mir2rs` API adapters ahead of
[retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md).

Non-goals: retiring the final `Display`/`Error`/doc-comment `mir2rs` adapters
(owned by
[retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md));
breaking public semver or `wasm32` size budgets.

## Plan

1. **`kodecs-mp4`**:
   - Move remaining `Indexer`/`Writer`/`Repair`/`recording`, `inspect` box
     traversal, and `fmp4::{Demux, Stream, Mux}` state logic into
     `kodecs-mp4`'s `.rt` core, and ensure `kodecs-mp4/src/lib.rt` exports the
     MP4 demuxer cleanly for [demo-wasm-to-snek-js](/quest/m3/retire-rust-shells/demo-wasm-to-snek-js.md).
2. **`kodecs-rtsp`**:
   - Move RTSP Basic/Digest auth (`auth.rs` — implementing Base64, MD5, and
     SHA-256 directly in `.rt` or via shared `rattle/sha256` with explicit
     secret zeroization, deleting `base64`, `md-5`, `sha2`, and `zeroize` Rust
     dependencies), `media.rs` depacketizer routing, and `client.rs` session
     orchestration into `kodecs-rtsp`'s `.rt` core.
3. **`kodecs-aec`**:
   - Move `dsp.rs` plane-length/channel/sample-rate validation and multi-stage
     `process_render`/`process_capture` pipeline orchestration into
     `kodecs-aec`'s `.rt` core, proving zero-alloc steady-state execution in
     `kodecs-aec/specs/Allows.antt` and preserving atomic validation before
     mutating stream state.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records for
     all three crates.
   - Run `nix develop --command just ci` (native + `wasm32`),
     `just miri kodecs-mp4`, `just miri kodecs-rtsp`, `just miri kodecs-aec`,
     `just semver kodecs-mp4 kodecs-rtsp kodecs-aec`, and
     `just rattle-package kodecs-mp4 kodecs-rtsp kodecs-aec`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri`, `just semver`, and `just rattle-package`.

## Required

- [audio-protocol-hardening-leftovers](/quest/m1/audio-protocol-hardening-leftovers.md) - fixes `kodecs-aec` `Canceller::reset` stack copy, `kodecs-mp4` `Indexer::finish` OOM handling, and `kodecs-rtsp` `Credentials::authorization` secret leak before porting those files

## Related

- [wasm-exec-and-size-budgets-mp4-webrtc](/quest/m2/wasm-exec-and-size-budgets-mp4-webrtc.md) - `kodecs-mp4` WASM execution and size budget gate
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the remaining thin adapters across all 13 pure crates
