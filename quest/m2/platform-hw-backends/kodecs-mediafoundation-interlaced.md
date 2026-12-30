# [S] Flag interlaced frames and reject single-field outputs in kodecs-mediafoundation

## Goal

Expose interlaced-picture status on `kodecs-mediafoundation::DecodedFrame`
(derived from `MF_MT_INTERLACE_MODE` and `MFSampleExtension_Interlaced`) and
fail closed with `Error::Unsupported` on half-height single-field MFT outputs
before the crate's first crates.io publish, verified on Windows hardware with
both progressive and real 1080i streams.

Non-goals: D3D11 `ID3D11VideoProcessor` GPU deinterlacing inside
`kodecs-mediafoundation`, adding a `DecoderConfig` struct for interlaced
opt-in, or migrating `moq-dev/moq`'s `moq-video` (downstream PR after publish).

## Plan

Decided 2026-12-30 (maintainer, `/quest-import` triage of
[#920](https://github.com/moq-dev/kodecs/issues/920)):

- ✅ Expose `pub interlaced: bool` on `DecodedFrame` (matching
  `EncodedFrame::keyframe: bool` and `Config::full_range: bool` in
  `kodecs-mediafoundation/src/lib.rs`, with field order deliberately not
  exposed in `0.1.0` — `DecodedFrame` is already `#[non_exhaustive]`, so a
  field-order attribute can be added non-breakingly later if a caller needs it
  and Media Foundation reports it reliably on mixed streams) for woven
  full-height frames and reject half-height single-field outputs
  (`MFVideoInterlace_FieldSingleUpper` / `MFVideoInterlace_FieldSingleLower`)
  with `Error::Unsupported`, keeping `Decoder::open(Codec)` simple and
  unblocking `moq-dev/moq`'s `moq-video` Windows migration (which actively
  decodes 1080i broadcast video via MF + CPU top-field deinterlacing per
  `moq-dev/moq#11889` and has no other interlaced-capable Windows decoder).
  - Rejected: fail-closed opt-in `DecoderConfig` — widens the pre-`0.1.0`
    public API for a single toggle without preventing woven output for callers
    that need it.
  - Rejected: unconditional `Error::Unsupported` on all interlaced streams —
    blocks `moq-video`'s Windows migration or drops 1080i broadcast support.
  - Rejected: D3D11 `ID3D11VideoProcessor` deinterlacing in
    `kodecs-mediafoundation` — violates the thin-shell rule and was already
    rejected in `moq-dev/moq#11889`.
  - Rejected: ignoring interlace metadata — hides `IMFSample`/`IMFMediaType`
    from callers (making 1080i look progressive) and leaves half-height
    single-field buffers unguarded.

Pre-publish blocker: finish before removing `release = false` for
`kodecs-mediafoundation` in `.release-plz.toml`.

### Implementation steps

1. **Empirical Windows hardware probe first (do not guess MFT defaults)**:
   - On a Windows host (`windows`), inspect the exact `MF_MT_INTERLACE_MODE`
     (on negotiated output media types) and `MFSampleExtension_Interlaced` (on
     output `IMFSample`s) values emitted by Microsoft's H.264 and HEVC decoder
     MFTs on:
     - progressive H.264 and H.265 streams (do *not* blindly reject
       `MFVideoInterlace_MixedInterlaceOrProgressive` or
       `MFVideoInterlace_Unknown` in `negotiate()` if MF negotiates them for
       progressive streams and signals per-sample via
       `MFSampleExtension_Interlaced`), and
     - a real 1080i H.264 stream (matching `moq-dev/moq`'s
       `rs/moq-video/src/decode/test_data/1080i.h264`).
   - Record the observed `MF_MT_INTERLACE_MODE` and
     `MFSampleExtension_Interlaced` values in PR `## Validation`.
2. **Extract pure interlace classification into
   `kodecs-mediafoundation/src/policy.rs`**:
   - Add a platform-independent classifier taking the negotiated
     `MF_MT_INTERLACE_MODE` value (mapped to an internal enum or raw `u32`
     constants) and optional per-sample `MFSampleExtension_Interlaced` flag:
     - `Progressive`: progressive output (`interlaced = false`), unless a
       contradictory per-sample interlaced flag is set (document and handle
       consistently with empirical MFT behavior).
     - `FieldInterleavedUpperFirst` / `FieldInterleavedLowerFirst`: full-height
       woven interlaced frame (`interlaced = true`; document woven full-height
       semantics on `DecodedFrame::interlaced`).
     - `MixedInterlaceOrProgressive`: consult `MFSampleExtension_Interlaced`
       per sample (defaulting according to the empirically verified progressive
       MFT behavior when absent).
     - `FieldSingleUpper` / `FieldSingleLower`: fail closed with
       `Error::Unsupported(...)` (half-height single-field buffers would break
       picture height assumptions and cropping).
     - Unknown/absent metadata: handle per the empirical probe without silently
       misclassifying explicitly interlaced or single-field outputs.
   - Add unconditional Linux CI unit tests in `src/test.rs` covering every
     mode, contradictory/absent sample extensions, single-field rejection, and
     mid-stream format changes.
3. **Wire into `Decoder::negotiate` and `Decoder::pull`
   (`kodecs-mediafoundation/src/mf/decode.rs`)**:
   - In `negotiate()` (`src/mf/decode.rs:172-192`), read `MF_MT_INTERLACE_MODE`
     from the negotiated NV12 `IMFMediaType`, reject single-field modes
     immediately via `policy`, and store the negotiated mode alongside
     `self.crop` (so `Step::StreamChange` at `src/mf/decode.rs:159` refreshes
     it on mid-stream format changes).
   - In `Decoder::pull` (`src/mf/decode.rs:154-168`), read
     `MFSampleExtension_Interlaced` from each output `IMFSample`, combine it
     with the negotiated mode via `policy`, and populate the new field on
     `DecodedFrame` (`src/mf/decode.rs:26-31`, already `#[non_exhaustive]`).
   - Document and test that returning `Err(Error::Unsupported)` inside
     `Decoder::run` (`src/mf/decode.rs:144-151`) leaves the session cleanly
     ended (`self.ended = true`, subsequent calls return `Err(Error::Ended)`).
4. **Windows hardware tests and CI**:
   - Add `#[ignore = "requires Media Foundation hardware MFT"]` tests in
     `kodecs-mediafoundation/tests/hardware.rs` verifying progressive H.264/H.265
     frames report non-interlaced and a real 1080i H.264 stream reports
     interlaced with full-height frames (failing loudly when hardware MFTs are
     absent).
   - Run native Windows `just ci` + ignored hardware tests on `windows`, and
     `nix develop --command just ci` on Linux.

## Hosts

- windows - real Media Foundation H.264/H.265 hardware tests with progressive and 1080i streams

## Closes

- [#920](https://github.com/moq-dev/kodecs/issues/920)

## Related

- [#852](https://github.com/moq-dev/kodecs/pull/852) - PR that created `kodecs-mediafoundation`
- [kodecs-mediafoundation-set-bitrate](/quest/m2/platform-hw-backends/kodecs-mediafoundation-set-bitrate.md) - sibling `kodecs-mediafoundation` follow-up for `moq-video` parity
