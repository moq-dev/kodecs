# [S] Fix kodecs-h265 writer validation and kodecs-mp4 poisoned-reader error (non-breaking)

## Goal

Fix the non-breaking correctness and API-contract bugs left by PRs `#796`
(`kodecs-h265` header writer) and `#811` (`kodecs-mp4` reader poisoning)
without triggering a second breaking bump after release PR `#791` shipped
`kodecs-h265 0.6.0` and `kodecs-mp4 0.2.0`: enforce H.265 `coded` alignment and
consistent `WriteError::Range` reporting on `level_idc == 0`, document
`framerate(0)` explicitly while fixing `kodecs-vaapi` to pass nonzero
framerates, fix misleading `EncodedHeader` docs and silent `.rt` drops, and
report `Error::State` instead of `Error::Eof` whenever a poisoned `kodecs-mp4`
handle is reused.

Non-goals: breaking `kodecs-h265` builder signatures (`framerate(u32)` ->
`NonZeroU32` or rejecting `framerate == 0` while `kodecs-vaapi 0.11.0` still
passes `config.framerate = 0` for unknown rates) or removing `Tools::FALLBACK`
(deferred together to the next breaking `kodecs-h265` release); changing
emitted wire bytes for valid inputs.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` audit of `#796` and `#811`,
updated after release PR `#791` merged at `55785ac1`, and refined after
round-1 review caught `kodecs-vaapi`'s documented `framerate: 0` "unknown"
contract):

- ✅ Keep both fixes API-compatible on `kodecs-h265 0.6.x` and `kodecs-mp4 0.2.x`:
  fix `SpsBuilder` `level_idc == 0` (`WriteError::Range`) and coded alignment,
  document `framerate(0)`'s `time_scale = 1` fallback on `0.6.x` while updating
  `kodecs-vaapi/src/encode/h265.rs` to pass `config.framerate.max(1)` with a
  regression test, fix `EncodedHeader` docs and `write.rt` range guards, and
  add `Error::State` to `#[non_exhaustive]` `kodecs_mp4::Error` across all
  poisoned handles; defer `framerate == 0` rejection / `NonZeroU32` framerate
  and `Tools::FALLBACK` removal to the next breaking `kodecs-h265` release
  (rejected: breaking `kodecs-vaapi 0.11.0` by rejecting `framerate == 0` in a
  `0.6.x` patch; taking an immediate breaking `0.6 -> 0.7` bump right after
  `#791`; dropping the fixes).

1. **`kodecs-h265` header writer (`rattle/kodecs_h265/src/{write.rs,write.rt}`) and `kodecs-vaapi`**:
   - **Preserve `0.6.x` `framerate(0)` compatibility while eliminating the silent surprise**:
     - `kodecs_vaapi::encode::Config::framerate` (`kodecs-vaapi/src/encode.rs:176-177`)
       documents `"0 when unknown"` and passes `config.framerate` straight to
       `VpsBuilder::framerate` and `SpsBuilder::framerate`
       (`kodecs-vaapi/src/encode/h265.rs:221-227`), and `kodecs-vaapi 0.11.0`
       depends on `kodecs-h265 = "0.6.0"`. Keep mapping `framerate == 0` to
       `time_scale = 1` in `0.6.x` and document it explicitly on
       `VpsBuilder::framerate` and `SpsBuilder::framerate`.
     - Update `kodecs-vaapi/src/encode/h265.rs:221-227` to pass
       `config.framerate.max(1)` and add a mock-driver H.265 test matching
       `an_unknown_framerate_still_builds_the_parameter_sets`
       (`kodecs-vaapi/src/encode.rs:2736`), preparing for `NonZeroU32`
       framerate in the next breaking `kodecs-h265` release.
   - **Fix `SpsBuilder::build` error classification and coded alignment**:
     - Return `Err(WriteError::Range)` when `self.level_idc == 0` (currently
       grouped into `Err(WriteError::Dimensions)` at `write.rs:188-200`,
       inconsistent with `VpsBuilder::build` at `write.rs:129`).
     - Reject `coded_width` or `coded_height` that is not a multiple of
       `1 << self.tools.log2_min_cb` with `Err(WriteError::Dimensions)` (per
       H.265 7.4.3.2.1; currently `SpsBuilder` can emit an invalid SPS that
       `kodecs_h265::Parser` rejects).
   - **Fix misleading docs and silent `.rt` truncation**:
     - Fix `EncodedHeader::bit_length()` docs (`write.rs:29-32`), which falsely
       say `"excluding RBSP padding"` while returning `bytes.len() as u32 * 8`
       (including `byte_alignment()` / RBSP trailing bits and
       emulation-prevention bytes), and fix `write_slice` (`write.rt:364`),
       which claims to return a packed-header bit length while returning
       `Vec<u8>`.
     - Replace silent early returns in private `BitWriter::ue` (`if value ==
       0xffff_ffff { return; }`, `write.rt:53-55`) and `BitWriter::se`
       (`if magnitude > 0x7fff_ffff { return; }`, `write.rt:64-66`) with
       private Rattle `requires` preconditions, and add explicit range guards
       in the exported functions (`write_sps`, `write_pps`, `write_slice` —
       returning `Option<Vec<u8>>` or checking bounds before calling `ue`/`se`)
       so the exported functions discharge every private `requires` without
       requiring preconditions on `snek.toml` exports.
   - Add unit tests covering `framerate(0)` on VPS/SPS and VA-API H.265,
     `level_idc == 0` returning `WriteError::Range` on both builders, unaligned
     `coded_width` / `coded_height` returning `WriteError::Dimensions`, and
     round-trip parsing of valid aligned headers.
2. **`kodecs-mp4` poisoned-handle error (`kodecs-mp4/src/`)**:
   - Add `State` (e.g. `"handle is unusable after a previous error"`) to
     `#[non_exhaustive] pub enum Error` in `kodecs-mp4/src/error.rs:18`
     (matching `kodecs-rtsp::Error::State` from `#817`).
   - Return `Err(Error::State)` instead of `Err(Error::Eof)` across every
     poisoned handle in `kodecs-mp4`:
     - `fmp4::Demux` (`kodecs-mp4/src/fmp4/demux.rs:122`) and `fmp4::Stream`
       (`kodecs-mp4/src/fmp4/mod.rs:62,81,107`),
     - `mp4::Writer` and `mp4::Repair`
       (`kodecs-mp4/src/mp4/recording.rs:78,89,117,128`), and
     - failed `mp4::Indexer` (`kodecs-mp4/src/mp4.rs:290-315`: check
       `Step::Failed` **before** the range-length check at `mp4.rs:293` so a
       non-empty `push` after failure returns `Error::State` rather than
       `Error::Eof`, return `Error::State` from `finish` when `Step::Failed`,
       keep `Error::Eof` when `finish()` is called with `next_range().is_some()`
       on an unfailed incomplete file, and test a non-empty `push` after
       failure).
   - Keep `Error::Eof` strictly for truncated or incomplete input.
   - Update `kodecs-mp4/README.md:56`, rustdoc comments, `kodecs-mp4/src/fuzz.rs:111-112`,
     and unit tests to expect `Error::State` on post-error reuse.
3. **Verification**:
   - Run `just rattle-prove` on Linux for `rattle/kodecs_h265` and commit
     refreshed `rattle/kodecs_h265/mir/` records.
   - Run `nix develop --command just ci`, `just rattle-package`, and
     `just semver` confirming `kodecs-h265`, `kodecs-vaapi`, and `kodecs-mp4`
     remain API-compatible with `0.6.0`, `0.11.0`, and `0.2.0`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just semver`.
