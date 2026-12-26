# [XS] Release kodecs-vaapi and kodecs-nvenc carrying #621 decoder bounds

## Goal

Publish `kodecs-vaapi >= 0.7.2` and `kodecs-nvenc >= 0.6.2` on crates.io
carrying [#621](https://github.com/moq-dev/kodecs/pull/621) (VA-API/NVDEC
decoder allocation bounds and missing-reference refusal, plus `kodecs-vaapi`'s
H.264 `redundant_pic_cnt > 0` slice skipping) and verify the published crate
artifacts contain `#621` so `moq-dev/moq`'s
`quest/0.22.0/security-hardening/hw-decode-single-picture-au.md` can proceed.

Non-goals: adding new `redundant_pic_cnt > 0` code changes (already landed on
`main` in [#621](https://github.com/moq-dev/kodecs/pull/621) at
`kodecs-vaapi/src/decode.rs:707-710` with regression test
`a_redundant_h264_picture_is_skipped` at
`kodecs-vaapi/src/decode/test/bounds.rs:374-391`); bumping `moq-dev/moq`'s
`Cargo.lock` here.

## Role

- advice

## Plan

Imported from [#633](https://github.com/moq-dev/kodecs/issues/633).

Settled (2026-12-26, maintainer, `/quest-import` of
[#633](https://github.com/moq-dev/kodecs/issues/633)):

- ✅ Track crates.io publication of `kodecs-vaapi >= 0.7.2` and
  `kodecs-nvenc >= 0.6.2` in an `[XS]` `m1` release-tracking quest so `#633`
  stays open until crates.io actually serves `#621`, while recording that item
  1 (`redundant_pic_cnt > 0` skipping) already landed in `#621` (rejected:
  leaving `#633` unlabeled; closing `#633` before crates.io publishes).

Steps once the maintainer merges release PR
[#561](https://github.com/moq-dev/kodecs/pull/561) (or a later `release-plz` PR
covering `6907f9ffe3`):

1. Confirm `.github/workflows/release.yml` succeeded on `main` and pushed tags
   `kodecs-vaapi-v0.7.2` (or newer) and `kodecs-nvenc-v0.6.2` (or newer) that
   are descendants of `6907f9ffe3` (`#621`).
2. Verify the published crates.io tarballs and checksums for those exact
   versions contain `#621`'s changes: `kodecs-vaapi` carries the decoder bounds
   (`MAX_PICTURES_PER_CALL`) and H.264 `header.redundant_pic_cnt > 0` skip
   logic in `kodecs-vaapi/src/decode.rs`, while `kodecs-nvenc` carries `#621`'s
   decoder bounds and failure handling in `kodecs-nvenc/src/decode/state.rs`
   (`redundant_pic_cnt > 0` skipping is `kodecs-vaapi`-only).
3. If a VA-API or NVIDIA GPU host is available, run `just vaapi` / `just nvidia`
   against the released tag (`#621`'s PR validation ran without a live GPU) and
   record the result (or remaining hardware verification gap) in the closing PR.
4. Delete this quest (closing `#633`) once both crates are live and verified on
   crates.io.

## Waiting

- Maintainer (action): review and land release PR [#561](https://github.com/moq-dev/kodecs/pull/561) (or a superseding `release-plz` release PR containing `#621`), and confirm `.github/workflows/release.yml` publishes `kodecs-vaapi >= 0.7.2` and `kodecs-nvenc >= 0.6.2` to crates.io. Verify via `git tag --list 'kodecs-vaapi-v*' 'kodecs-nvenc-v*'` descending from `6907f9ffe3` and crates.io API metadata showing the published versions.

## Closes

- [#633](https://github.com/moq-dev/kodecs/issues/633)

## Related

- [PR #621](https://github.com/moq-dev/kodecs/pull/621) - landed VA-API/NVDEC bounds and `kodecs-vaapi/src/decode.rs:707-710` `redundant_pic_cnt > 0` skipping on `main`
- [PR #561](https://github.com/moq-dev/kodecs/pull/561) - open `release-plz` PR queuing `kodecs-vaapi 0.7.2` and `kodecs-nvenc 0.6.2`
