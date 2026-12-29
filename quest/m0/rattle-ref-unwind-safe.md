# [S] Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards

## Goal

Restore `std::panic::RefUnwindSafe` (and `UnwindSafe` where sound) on public
types wrapping `mir2rs` opaque `UnsafeCell` handles across `kodecs-h264`,
`kodecs-opus`, and the remaining native-Rattle crates (`kodecs-mp4`,
`kodecs-rtsp`, `kodecs-aac`, `kodecs-aec`, `kodecs-flv`, `kodecs-yuv`), with
compile-time auto-trait assertions preventing silent semver regressions.

Non-goals: changing `mir2rs` code generation itself (tracked upstream in
[kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699)); altering
`kodecs-alsa::pcm::SwParams`'s `&mut RawPcm` borrow (intentionally
`!UnwindSafe`); or modifying `.rt` sources, wire formats, or `mir/` records.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` audit of `#791`, `#809`, `#822`,
and Nightly `#831`):

- ✅ Restore `RefUnwindSafe` across `kodecs-h264`, `kodecs-opus`, and every
  other opaque-handle Rattle crate with compile-time trait assertions, and
  track the root `mir2rs` fix upstream in
  [kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699) (rejected:
  fixing only `kodecs-h264` and `kodecs-opus`; leaving downstream crates like
  `moq-audio` to wrap handles in `AssertUnwindSafe`).

Note: release PR `#791` already merged (`55785ac1`) shipping `kodecs-h264 0.9.0`
and `kodecs-opus 0.5.0`. Restoring `RefUnwindSafe` is an additive,
semver-compatible patch release across affected crates.

1. **`kodecs-h264`**:
   - PR `#809` put `api::RowBins` (`kodecs-h264/src/encode/cabac.rs:105`,
     wrapping `mir2rs`'s `UnsafeCell`) inside `Encoder` (`src/encode/mod.rs:178`),
     stripping `RefUnwindSafe` from `pub struct Encoder` and triggering Nightly
     Semver failure `#831` and an accidental `0.8.1 -> 0.9.0` bump in `#791`.
   - PR `#766` (`230e74c9`, merged right after `#791`) then wrapped opaque
     `api::Parser` inside `pub struct Parser` (`kodecs-h264/src/syntax/parser.rs:67-72`,
     which also sits inside `pub struct Decoder` at `src/decode/decoder.rs:141`)
     and opaque `api::Reader<'a>` inside `pub struct BitReader<'a>`
     (`src/syntax/bits.rs:43-45`, re-exported at `src/syntax/mod.rs:21`),
     stripping `RefUnwindSafe` from `Parser`, `Decoder`, and `BitReader<'_>` on
     `main` as well.
   - Verify no `&self` method on `api::States`, `api::Neighbour`,
     `api::RowBins`, `api::Writer`, `api::Parser`, or `api::Reader<'_>` mutates
     through `UnsafeCell`, then add `impl std::panic::RefUnwindSafe` for those
     handles (matching `kodecs-rtmp/src/lib.rs:48-56` and
     `kodecs-h264/src/dpb.rs:231-232`).
   - Add a compile-time `Send + UnwindSafe + RefUnwindSafe` test covering
     `Encoder`, `Decoder`, `Parser`, `BitReader<'_>`, and `Dpb` (under both
     default and `--no-default-features` / `--features decode` sets where each
     exists).
2. **`kodecs-opus`**:
   - `Encoder` already lacked `RefUnwindSafe` (breaking `moq-audio` in
     [moq-dev/moq#14937](https://github.com/moq-dev/moq/issues/14937)), and PR
     `#822` stripped `RefUnwindSafe` from `Decoder` (`src/safe/decoder.rs:110`)
     by wrapping `Streams` in an opaque `mir2rs` handle.
   - Verify `&self` methods on `api::OpusEncoder` and `api::Streams` are
     read-only, add `impl std::panic::RefUnwindSafe` (and `UnwindSafe` if
     needed) in `kodecs-opus/src/lib.rs` (or `src/safe/{encoder,decoder}.rs`),
     and add a compile-time `Send + Sync + UnwindSafe + RefUnwindSafe` check
     (using the traits each type sounds to implement, at minimum
     `Send + UnwindSafe + RefUnwindSafe`) for `Encoder` and `Decoder`.
3. **Audit remaining Rattle crates**:
   - Check every public struct holding an `api::*` handle across `kodecs-mp4`
     (`fmp4::{Stream, Demux}`, `mp4::{Writer, Repair, Finish, Indexer}`,
     `tables::View`), `kodecs-rtsp` (`Session`, `Depacketizer`), `kodecs-aac`
     (`Decoder`, `AdtsDecoder`, `Encoder`), `kodecs-aec` (`AudioProcessor`,
     `NoiseSuppressor`, `Agc2`, `BandSplitter`, `Limiter`), `kodecs-flv`, and
     `kodecs-yuv`.
   - For every handle whose `&self` methods only inspect state and never mutate
     through `UnsafeCell`, add `impl std::panic::RefUnwindSafe` with a short
     soundness comment and a compile-time auto-trait assertion in each crate's
     tests (matching `kodecs-rtmp/src/lib.rs:104`,
     `kodecs-mpegts/src/demux/test.rs:5`, and
     `rattle/kodecs_h265/src/dpb/test.rs:426`).
4. **Verification**:
   - Run `nix develop --command just ci`, `just rattle-package`, and
     `just semver` on Linux, confirming all auto-trait tests pass and no
     `auto_trait_impl_removed` warnings appear.

## Hosts

- linux - run `just ci`, `just rattle-package`, and `just semver`.

## Related

- [#831](https://github.com/moq-dev/kodecs/issues/831) - Nightly Semver failure that surfaced the `kodecs-h264::Encoder` and `kodecs-opus::Decoder` regressions
- [moq-dev/moq#14937](https://github.com/moq-dev/moq/issues/14937) - downstream `moq-audio` Opus `Encoder` `RefUnwindSafe` failure resolved by this quest
- [kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699) - upstream `mir2rs` fix to emit `RefUnwindSafe` on opaque handles automatically
