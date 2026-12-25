# [M] Bound hardware decoder allocations and fail loud on missing references

## Goal

Bound untrusted bitstream resource allocations in `kodecs-vaapi` and `kodecs-nvenc`, refuse H.264/H.265 slices that cannot reference any real DPB picture (and missing active H.265 references) instead of submitting invalid slots to VA-API, make H.265 `begin_picture` state updates atomic on failure, and validate NVDEC `min_num_decode_surfaces` and `CurrPicIdx` bounds before allocating — all strictly non-breaking with zero new public API surface.

Non-goals: breaking `kodecs_vaapi::decode::Config` or `DecodeError` (bundled into [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) so `kodecs-vaapi` takes one breaking bump), adding speculative `kodecs_nvenc::decode::Error` variants or an uncalled `decode::Config::max_size` option, modifying `kodecs-h265`'s parser (left to [Replace kodecs-h265 with Rattle](/quest/m2/kodecs-h265-rattle.md); remuxers still parse Level 8.5), or changing codec/profile scope.

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` audit):

- ✅ Fix all non-breaking `kodecs-vaapi` and `kodecs-nvenc` bounds and missing-reference refusals in `m1` without growing public API surface, deferring breaking `kodecs-vaapi` `Config`/`DecodeError` API changes into [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) (rejected: breaking `kodecs-vaapi` twice ahead of `moq-dev/moq#13809`; adding uncalled `kodecs_nvenc::decode::Config::max_size` or unverified `Error::NeedSequenceHeader` variants before reproducing on real hardware).
- ✅ Keep `kodecs-h265/src/sps.rs` Level 8.5 parsing intact for remuxers and enforce the pixel/dimension ceiling at `kodecs-vaapi`'s decoder boundary (rejected: editing `kodecs-h265` ahead of its Rattle replacement).

Changes:

1. **`kodecs-vaapi` H.265 bounds, missing-reference refusal, and atomic `begin_picture`** (`kodecs-vaapi/src/decode/h265.rs`):
   - **Level 8.5 & dimension bounds (`format(sps)` at `:607-668`)**: `kodecs-h265/src/sps.rs:600-605` sets `max_luma_ps = None` for `general_level_idc == 255` (Level 8.5), allowing a `16888×16888` SPS to reach `Sequence::new` / `SurfacePool::new`. Reject `general_level_idc == 255` and any SPS whose coded luma sample count exceeds Level 6.2 `MaxLumaPs` (35,651,584 samples) or whose coded dimensions exceed the VA display's `VAConfigAttribMaxPictureWidth` / `VAConfigAttribMaxPictureHeight` when reported by libva.
   - **Refuse missing active references (`derive_rps` at `:424,446`, `decode_slice` at `:519`, `va_ref_pic_list` at `:884-895`)**: fail loud in `decode_slice` whenever any active P/B slice reference slot in `list0` or `list1` is `None` or missing from `current.references` instead of only calling `tracing::warn!` and submitting `0xff` slots to the GPU. Keep absent `st_foll`/`lt_foll` entries (unused by the current picture, as in open-GOP CRA/RADL) and RASL skipping (`:341-344`) working.
   - **Atomic `begin_picture` (`:334-368`)**: validate `references.len() <= MAX_VA_REFERENCES` and allocate the surface handle / VA parameter buffers before committing `first_picture_in_bitstream`, `first_picture_after_eos`, `irap_no_rasl_output_flag`, and DPB mutations (or roll them back on error) so a failed `begin_picture` leaves decoder state consistent.
2. **`kodecs-vaapi` H.264 parser budget, missing-reference refusal, and checked readback** (`kodecs-vaapi/src/decode.rs`):
   - **Parser NAL budget (`:633`)**: replace `Parser::new(usize::MAX)` by deriving the budget directly from `kodecs_h264::Limits::new(Profile::High, false, Level::L6_2)` (`max_nal_bytes`, `800_000 * 1500 / 8 = 150_000_000` bytes, matching `kodecs-h264/src/decode/decoder.rs:23`), keeping `kodecs_vaapi::decode::Config` unchanged for semver compatibility.
   - **Refuse H.264 P/B slices with no real reference, repeated `frame_num`, and stale post-SPS POC state (`:743-760,777-783,845,910-913,957-965,1015-1030,1772-1777,1945-1953`)**:
     - H.264 allows `list0.len() < num_ref_idx_l0_active` and `nonexisting` gap entries in `list0`/`list1` as long as no macroblock's `ref_idx` selects them (8.2.4.2, 8.2.5.2; matching `kodecs-h264/src/decode/refs.rs:353-392`). In `decode_slice`, refuse only P/B slices that have **no real reference at all** (zero entries with `entry.reference.is_some()` in `list0` for P slices, or in either required list / both lists for B slices — such as mid-stream P/B slices on an empty DPB or an all-`nonexisting` DPB), and fill unused active slots safely (using a valid surface from the list or verifying against all 99 ITU conformance streams including `MR4_TANDBERG_C`/`MR5_TANDBERG_C` and multi-ref PPS defaults after an IDR).
     - In `begin_picture` (`:777-783`), progressive H.264 (`frame_mbs_only_flag == 1`) forbids repeating `prev_ref_pic_info.frame_num` after a prior reference picture (7.4.3; matches `kodecs-h264/src/decode/decoder.rs:970-973`). Trigger `handle_frame_num_gap` on repeated `frame_num` (once a prior reference exists in the sequence) instead of silently accepting a lost full `MaxFrameNum` cycle or duplicate slice header.
     - In `apply_sps` (`:743-760`), when the active sequence format changes and `self.drain()` empties the DPB (`:758`), also reset `prev_ref_pic_info`, `prev_pic_info`, and `max_long_term_frame_idx_plus1` (as `reset()` does) so a non-IDR picture after a resolution/parameter change never derives its POC against the previous sequence's stale state.
   - **Checked `pack_nv12` buffer sizing (`:1448`)**: replace unchecked `width * (height + chroma_rows)` and `width * height` with `checked_add`/`checked_mul`, failing with an error on overflow.
3. **`kodecs-nvenc` NVDEC surface-count & surface-index validation** (`kodecs-nvenc/src/decode/state.rs`):
   - **Surface count bound (`state.rs:129`)**: bound `format.min_num_decode_surfaces` to a codec-grounded ceiling (`<= 32`, covering H.264/H.265 16-frame DPB and AV1 8-slot reference pool plus display headroom, instead of accepting up to `u8::MAX = 255`), returning existing `Error::Unsupported` on excess.
   - **Timestamp-index bound (`state.rs:194-205`)**: in `State::decode`, validate `index < usize::try_from(active.hardware.surfaces)` before resizing/indexing `self.timestamps`, preventing an out-of-range `CurrPicIdx` from driving unbounded `self.timestamps.resize(index + 1, 0)` allocation.
   - **Empirical mid-stream join check (`state.rs:291-294`)**: test feeding a stream starting at a P picture (without an initial sequence header) under `just nvidia`. If CUVID stays silent and `decode` returns `Ok(())` with no pictures as documented, add a regression test pinning that behavior and keep `decode::Error` unchanged; only file a follow-up issue if real hardware actually fires `no_sequence()` (`Error::Unsupported`) on mid-stream join.
4. **Verification**:
   - Add offline mocked VA-API and NVDEC unit tests covering Level 8.5 rejection, missing active H.265 references, H.264 P/B slices on empty/all-`nonexisting` DPB, H.264 repeated `frame_num` rejection, `apply_sps` POC-state reset on sequence change, H.264 valid short-list P slices after IDR (`num_ref_idx_l0_active > 1` with 1 DPB entry), atomic H.265 `begin_picture` failure recovery, `min_num_decode_surfaces > 32` rejection, and out-of-range `CurrPicIdx` rejection; add regression coverage to `vaapi_h264` and `vaapi_h265` fuzz targets.
   - Run `nix develop --command just ci` on Linux, `just vaapi` on `desktop` (confirming all 99 ITU H.264 conformance streams including `MR4_TANDBERG_C`/`MR5_TANDBERG_C` stay green), and `just nvidia` on `nixos` or `windows` (noting any hardware host gap in the PR if unavailable).

## Hosts

- linux - `kodecs-vaapi` compiles and tests on Linux only

## Related

- [Fix kodecs-vaapi H.265 PicLatencyCount ordering and H.264 ref list modification](/quest/m1/vaapi-dpb-latency-and-rplm.md) - sibling VA-API H.264/H.265 DPB and reference-list fixes
- [Clear stale NVDEC timestamp slots across sequence changes, flushes, and unpaired second fields](/quest/m1/nvdec-timestamp-attribution.md) - also edits `kodecs-nvenc/src/decode/state.rs`
- [Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) - also edits `kodecs-vaapi/src/decode.rs` and `kodecs-nvenc/src/decode/state.rs`
- [Fix NVDEC/NVENC concurrency segfault](/quest/m1/nvenc-nvdec-concurrency-segfault.md) - sibling NVDEC teardown fix in `kodecs-nvenc/src/decode/`
- [Zero-alloc H.264 slice headers & VA-API single-scan](/quest/m2/h264-streaming-slice-header.md) - edits adjacent `kodecs-vaapi/src/decode.rs:634,655`; preserve the Level 6.2 `Parser` budget at `:633`
- [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - adds breaking typed `DecodeErrorKind` and `#[non_exhaustive]` `decode::Config` with configurable `max_size`/`max_level`
- [Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - sibling NVDEC/NVENC async pipeline quest
- [Replace kodecs-h265 with Rattle](/quest/m2/kodecs-h265-rattle.md) - future H.265 parser replacement
- [moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809) - downstream `moq-video` hardware backend adoption
