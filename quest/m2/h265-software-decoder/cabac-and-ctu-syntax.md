# [M] Implement proven Rattle HEVC CABAC engine, CTU/CU/TU syntax, and differential test harness

## Goal

Lay the foundation for `kodecs-h265`'s software decoder behind a `decode`
feature: implement the proven native-Rattle HEVC CABAC arithmetic decoder
(9.3), context initialization (including WPP/tile entry-point resets), CTU
quadtree / CU / PU / TU / residual syntax decoding (including luma MPM and
chroma intra prediction mode derivation needed for 4x4/8x8 scan-order
selection), picture/plane layout validation, and a differential test harness
comparing decoded outputs against FFmpeg on pinned Main-profile HEVC test
streams.

Non-goals: pixel reconstruction (transforms/intra owned by
[transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md),
inter MC/MVP owned by
[inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md),
deblocking/SAO owned by
[loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md));
changing `kodecs-h265`'s `--no-default-features` syntax-only footprint.

## Plan

1. **Feature gating and picture/decoder scope check**:
   - Add an opt-in `decode` feature in `kodecs-h265/Cargo.toml` (keeping
     `--no-default-features` syntax + DPB lean, and adding `--no-default-features`
     plus `--features decode` checks to `just/gate.just`).
   - Add `Sps::check_decoder_scope` enforcing progressive 8-bit 4:2:0 Main
     profile within Table A.8/A.9 level limits and rejecting unsupported
     profiles, bit depths, chroma formats, or extensions with
     `Error::Unsupported`.
   - Implement proven `.rt` picture/CTB grid sizing and reference-plane padding
     layout (zero-alloc `no_more` geometry helpers + fallible plane allocation).
2. **Proven Rattle HEVC CABAC arithmetic engine and CTU/CU/PU/TU syntax**:
   - Port HEVC CABAC arithmetic decoding (9.3.4.3 — `ivlCurrRange`,
     `ivlOffset`, `decode_decision`, `decode_bypass`, `decode_terminate`,
     context tables & QP-based init, WPP/tile substream entry-point switching
     and CABAC state save/restore) into `#![total]` / `#![never_panics]` /
     `no_more` `.rt` modules with register-bound and transition proofs in
     `.antt`.
   - Implement proven `.rt` CTU quadtree recursion (`coding_quadtree`),
     `coding_unit` (including luma MPM list construction and luma/chroma intra
     prediction mode derivation per 8.4.2-8.4.3, since `residual_coding` scan
     selection for 4x4 and 8x8 intra transform blocks depends on the derived
     intra mode), `prediction_unit` syntax, `transform_tree` /
     `transform_unit`, and `residual_coding` (4x4 coefficient groups,
     diagonal/horizontal/vertical scans, `last_sig_coeff`, `coded_sub_block`,
     `sig_coeff`, `coeff_abs_level_greater{1,2}`, `coeff_abs_level_remaining`,
     sign-data hiding, transform skip, PCM) with bounded stack/recursion proofs
     and `specs/Allows.antt` entries.
3. **Differential harness and test streams**:
   - Add pinned Main-profile HEVC test fixtures (I-only, P/B, tiles, WPP,
     dependent slice segments, cropping, scaling lists, transform skip, PCM) in
     `inputs/` or `kodecs-h265/tests/data/` and wire a syntax/residual
     validation + FFmpeg reference comparison harness (in
     `kodecs-h264-reference` or a dedicated unpublished harness crate).
4. **Verification**:
   - Follow the clean-room rule in `AGENTS.md` (ITU-T H.265 spec only; never
     read FFmpeg, x265, or libde265 source).
   - Run `just rattle-prove` on Linux, commit `mir/` records, verify
     `--no-default-features` and `--features decode` (native + `wasm32`),
     add CABAC/CTU fuzz targets, and run `nix develop --command just ci` and
     `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and differential harness checks.

## Related

- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md)
- [transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md) - Wave 2 consumer
- [inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md) - Wave 2 consumer
