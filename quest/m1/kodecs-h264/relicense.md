# [M] moq-dev/moq moves to kodecs-h264 0.2

## Goal

kodecs-h264 0.2 is MIT OR Apache-2.0, its public API the clean parsers, writer,
and builders, with the cros-codecs-derived code deleted. moq-dev/moq's moq-mux
and moq-video (NVENC, VA-API, and OpenH264 paths), which still depend on the
published 0.1, move onto the published 0.2 and the kodecs-vaapi release built
on it (after 0.2.0), and build and pass their tests there, in moq-dev/moq's own bump PR.

## Plan

- kodecs-vaapi moved onto kodecs-h264 0.2 in https://github.com/moq-dev/kodecs/pull/106,
  dropping interlaced decode (maintainer decision,
  https://github.com/moq-dev/kodecs/pull/90#issuecomment-7369654057). Its public
  API is unchanged, and moq-video's VA-API path built and passed against it
  through a local `[patch.crates-io]`.
- moq-mux reads catalog fields from interlaced SPSs: use `SpsMetadata`. Its MPEG-TS
  timing keeps an `Arc<Parser>` per stream for picture order counts, and its
  Annex B helpers use `BitReader::ebsp` and the lenient `unescape`.
- The bump PR runs `cargo clippy` and `cargo nextest` on moq-mux, moq-video
  (with `nvidia`), and the VA-API paths on Linux.

## Waiting

- Maintainer (action): merge the release-plz PR that publishes the kodecs-vaapi release built on kodecs-h264 0.2 (kodecs-h264 0.2.1 is out, but kodecs-vaapi 0.2.0 still depends on 0.1); `cargo info kodecs-vaapi` lists `kodecs-h264 ^0.2.1`
- moq-dev/moq: the bump PR, opened once both crates publish
