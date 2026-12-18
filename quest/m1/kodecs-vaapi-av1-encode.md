# [L] Add VAProfileAV1Profile0 hardware encoding to kodecs-vaapi

## Goal

Add low-latency IPPP `VAProfileAV1Profile0` hardware encoding to `kodecs-vaapi`
(`Codec::Av1` with `#[non_exhaustive]` and clean decode refusal, per-codec
default and validated `Config::qp`, `libva 2.23` AV1 bindings, and OBU packing
with per-keyframe Sequence Header OBUs, DMA-BUF/VPP and NV12 input, color
signaling, and clean capability refusal), verified on `desktop`'s AMD
`radeonsi` render node.

Non-goals: AV1 hardware decode (`decode::Decoder` and `decode::probe` cleanly
refuse `Codec::Av1`), B-frames / alt-ref / multi-reference GOPs or lookahead,
10-bit / Profile 1 / Profile 2 AV1 encoding, or Intel iHD AV1 verification if
no AV1-encode-capable Intel render node is available locally.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#358](https://github.com/moq-dev/kodecs/issues/358)): ✅ add low-latency IPPP
`VAProfileAV1Profile0` encoding in `kodecs-vaapi` with `#[non_exhaustive]`
`Codec::Av1` (clean decode refusal) and `Option<RangeInclusive<u8>>` per-codec
default/validated `Config::qp`, verified on `desktop`'s AMD `radeonsi`.

Semver & downstream context:
- Breaking API change (`kodecs-vaapi 0.5 -> 0.6`, mark the implementation PR
  title with `!` and document migration): adding `#[non_exhaustive]` and
  `Codec::Av1` to `kodecs_vaapi::Codec`, and changing `encode::Config::qp` from
  `RangeInclusive<u8>` to `Option<RangeInclusive<u8>>`.
- Downstream consumer: [moq-dev/moq#12147](https://github.com/moq-dev/moq/issues/12147) /
  [moq-dev/moq#12433](https://github.com/moq-dev/moq/pull/12433)
  (`quest/0.22.x/av1-encode/vaapi.md`) adopts `Codec::Av1` for `moq-video` /
  `moq-transcode` AV1 rungs once `kodecs-vaapi 0.6` is released.
- Reference peer: Chromium's `media/gpu/vaapi` AV1 encoder (listed in
  [upstream-sync.md](/quest/m2/upstream-sync.md), BSD-3-Clause) for libva AV1
  buffer layout, OBU packing, and backpatch bit-offset conventions.

- **Regenerate `libva 2.23` AV1 bindings & buffer wrappers**:
  - `kodecs-vaapi/bindgen.sh` already pins `libva 2.23.0` and
    `kodecs-vaapi/src/bindings/libva.rs` already carries
    `VAProfile::VAProfileAV1Profile0` and
    `VAEncPackedHeaderType::VAEncPackedHeaderRawData`.
  - Add the AV1 encode types and constants to `kodecs-vaapi/bindgen.sh`
    (`VAEncSequenceParameterBufferAV1`, `VAEncPictureParameterBufferAV1`,
    `VAEncTileGroupBufferAV1`, `VAConfigAttribValEncAV1`,
    `VAConfigAttribValEncAV1Ext1`, `VAConfigAttribValEncAV1Ext2`,
    `VA_ENC_PACKED_HEADER_RAW_DATA`, and any required AV1 flag constants) and
    regenerate `kodecs-vaapi/src/bindings/libva.rs`.
  - Add `EncPackedHeaderType::RawData`
    (`bindings::VAEncPackedHeaderType::VAEncPackedHeaderRawData`) in
    `kodecs-vaapi/src/buffer.rs`.
  - Add `kodecs-vaapi/src/buffer/av1.rs` wrapping the AV1 sequence, picture,
    and tile-group parameter buffers, and wire `Av1` variants into
    `EncSequenceParameter`, `EncPictureParameter`, and `EncSliceParameter` (for
    `VAEncTileGroupBufferAV1`, submitted as `VAEncSliceParameterBufferType`) in
    `kodecs-vaapi/src/buffer.rs`.
- **Public API changes (`codec.rs`, `decode.rs`, `encode.rs`)**:
  - Mark `kodecs_vaapi::Codec` `#[non_exhaustive]` and add `Codec::Av1` in
    `kodecs-vaapi/src/codec.rs`.
  - Cleanly refuse `Codec::Av1` in `decode::Decoder::new` and `decode::probe`
    (`kodecs-vaapi/src/decode.rs`) with a clear error rather than panicking.
  - Change `encode::Config::qp` in `kodecs-vaapi/src/encode.rs` to
    `Option<RangeInclusive<u8>>`:
    - `None` selects a codec-appropriate default (`DEFAULT_MIN_QP..=MAX_QP`,
      i.e. `24..=51`, for H.264/H.265; an AV1 qindex default in `0..=255`
      calibrated for `radeonsi` so H.264's `24..=51` does not pin AV1 to near-lossless
      qindex and break AV1 rate control).
    - `Some(range)` validates non-empty bounds per codec: floor `<=` ceiling
      with ceiling in `1..=51` for H.264/H.265 and ceiling in `1..=255` (floor
      in `0..=255`, respecting libva treating a zero ceiling as unset) for AV1.
  - Update crate/module docs (`kodecs-vaapi/Cargo.toml`,
    `kodecs-vaapi/src/lib.rs`, `kodecs-vaapi/src/encode.rs`) to document AV1
    encode (OBU output for AV1 vs Annex-B for H.264/H.265) and `Config::qp`,
    and add a `0.5 -> 0.6` entry to `kodecs-vaapi/MIGRATE.md` covering
    `#[non_exhaustive]` `Codec::Av1` and `Option<RangeInclusive<u8>>`
    `Config::qp`.
- **AV1 encoder implementation (`kodecs-vaapi/src/encode/av1.rs` & `encode.rs`)**:
  - Wire `Codec::Av1` into `profile` (`VAProfile::VAProfileAV1Profile0`),
    `encode_entrypoint`, `probe`, `limits` (adding an `av1::round` arm in
    `limits()` for AV1 superblock / surface alignment rounding and matching
    `encode_dmabuf`'s `unpadded` check), `Syntax::Av1`, and `Encoder::new` /
    `encode_surface`.
  - Query `VAConfigAttribEncAV1`, `VAConfigAttribEncAV1Ext1`,
    `VAConfigAttribEncAV1Ext2`, `VAConfigAttribEncPackedHeaders`, and
    `VAConfigAttribEncMaxRefFrames`, refusing drivers that lack
    `VAProfileAV1Profile0` encode support, required packed header support, or
    compatible tile/superblock/reference capabilities cleanly during `probe`
    and `Encoder::new`.
  - Implement low-latency IPPP coding in `kodecs-vaapi/src/encode/av1.rs`
    (keyframe + single-reference `LAST_FRAME` inter frames over the 2-surface
    recon ring, zero reordering, no B-frames or alt-ref).
  - Pack Temporal Delimiter (`OBU_TEMPORAL_DELIMITER`), Sequence Header
    (`OBU_SEQUENCE_HEADER`, repeated on every keyframe so late joiners can
    decode starting at any group, carrying `Config::color` via `color_config`),
    and Frame Header (`OBU_FRAME_HEADER`) OBUs with exact driver backpatch bit
    offsets (`bit_offset_qindex`, `bit_offset_loopfilter_params`,
    `bit_offset_cdef_params`, `bit_offset_segmentation`,
    `bit_offset_ref_frame_idx`, `size_in_bits`, etc. per libva's
    `VAEncPictureParameterBufferAV1`).
  - Support both `encode_dmabuf` (in-place aligned NV12 + VPP scale/convert for
    RGB/misaligned/different-color DMA-BUFs) and `encode_nv12` CPU upload, plus
    in-place `set_bitrate` rate-control updates.
- **Tests & hardware verification**:
  - Add unit tests (running in `just ci` without GPU) covering OBU bitstream
    packing and backpatch bit-offset calculations, per-codec `Config::qp`
    defaulting and validation, and `Codec::Av1` refusal in `decode::probe` /
    `decode::Decoder::new`.
  - Add `#[ignore = "requires a VA-API render node"]` AV1 tests in
    `kodecs-vaapi/src/encode.rs` decoded via FFmpeg (checking PSNR on NV12 and
    DMA-BUF/VPP inputs, late-joiner decode starting at a later keyframe to
    confirm repeated Sequence Header OBUs, BT.601/BT.709/full-range color
    signaling, rate control / `set_bitrate`, and clean refusal on devices
    without AV1 encode).
  - Run `nix develop --command just ci` and `just vaapi` on `desktop`'s AMD
    Radeon RX 9070 (`radeonsi`). Note Intel Meteor Lake+/Arc `iHD` AV1 as an
    untested driver gap in the PR per `AGENTS.md` unless tested locally.

## Hosts

- linux - requires a Linux VA-API render node with `VAProfileAV1Profile0` encode support (such as `desktop`'s AMD Radeon RX 9070 `radeonsi`) to run `just vaapi`

## Closes

- [#358](https://github.com/moq-dev/kodecs/issues/358)

## Related

- [Bound kodecs-vaapi's Intel iHD H.264 VBR burst rate on still-to-busy transitions](/quest/m1/kodecs-vaapi-ihd-h264-vbr-burst.md) - also updates `bindgen.sh`, `bindings/libva.rs`, `buffer.rs`, and `encode.rs`
- [Every fork has its upstream's fixes, and peers have been surveyed](/quest/m2/upstream-sync.md) - tracks Chromium's `media/gpu/vaapi` AV1 encoder as a reference peer
