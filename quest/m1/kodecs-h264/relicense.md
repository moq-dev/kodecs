# [S] moq-dev/moq moves to the clean kodecs-h264

## Goal

kodecs-h264 is MIT OR Apache-2.0, its public API the clean parsers, writer, and
builders, with the cros-codecs-derived code deleted, and its parsers take what
0.1's did. moq-dev/moq's moq-mux and moq-video (NVENC, VA-API, and OpenH264
paths), which still depend on the published 0.1, move onto the published
kodecs-h264 release that restores 0.1's parser scope and the kodecs-vaapi
release built on it, and build and pass their tests there, in moq-dev/moq's own
bump PR. MPEG-TS import keeps deriving H.264 timestamps from picture order count
for field-coded and MBAFF streams, as it did on 0.1.

## Plan

- https://github.com/moq-dev/moq/pull/10499 is the bump PR. It moved onto
  kodecs-h264 0.2.2, which parses only progressive streams, so it dropped the
  field-picture branches of moq-mux's AVC picture order count. Once the release
  carrying https://github.com/moq-dev/kodecs/pull/118 publishes, move it onto
  that release: restore the field branches from `SliceHeader::field_pic` and
  `bottom_field`, make its interlaced test expect a derived timestamp, drop the
  `doc/bin/ts.md` and changelog lines that say interlaced needs a PES PTS, and
  bump kodecs-vaapi to the release built on it. moq-mux's MPEG-TS clock takes
  the SPS from `Unit::Slice { header, sps, .. }` rather than looking it up by
  id, and moq-video's VA-API encoder builds `encode::Config` with
  `Config::new`, now that it is `#[non_exhaustive]`. Delete this quest once it
  merges.
- Decided (maintainer, https://github.com/moq-dev/kodecs/pull/118#issuecomment-7395906375):
  kodecs-h264's parser regains 0.1's scope rather than moq-mux narrowing MPEG-TS
  import or keeping its own slice-header parser. kodecs-vaapi's H.264 decode
  still refuses interlaced, now through `Sps::check_decoder_scope`.

## Waiting

- moq-dev/kodecs: release-plz publishes the kodecs-h264 release carrying https://github.com/moq-dev/kodecs/pull/118, and the kodecs-vaapi release built on it; `cargo info kodecs-h264` shows a version above 0.2.2 whose `Sps` has `check_decoder_scope`
- moq-dev/moq: https://github.com/moq-dev/moq/pull/10499 moves onto that release and merges; `gh pr view 10499 -R moq-dev/moq --json state` shows `MERGED`
