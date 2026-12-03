# [XS] moq-dev/moq moves to kodecs-h264 0.2

## Goal

kodecs-h264 0.2 is MIT OR Apache-2.0, its public API the clean parsers, writer,
and builders, with the cros-codecs-derived code deleted. moq-dev/moq's moq-mux
and moq-video (NVENC, VA-API, and OpenH264 paths), which still depend on the
published 0.1, move onto the published 0.2 and the kodecs-vaapi release built
on it (after 0.2.0), and build and pass their tests there, in moq-dev/moq's own bump PR.

## Plan

- https://github.com/moq-dev/moq/pull/10499 is the bump PR: kodecs-h264 0.2.2,
  kodecs-h265 0.2.1, and kodecs-vaapi 0.2.1. Its `just ci` and VA-API hardware
  tests passed, and its review is clean. Delete this quest once it merges.
- Interlaced decode was dropped by maintainer decision
  (https://github.com/moq-dev/kodecs/pull/90#issuecomment-7369654057).

## Waiting

- moq-dev/moq: https://github.com/moq-dev/moq/pull/10499 merges, after the maintainer settles its `## Waiting` decision on MPEG-TS timestamps for interlaced H.264; `gh pr view 10499 -R moq-dev/moq --json state` shows `MERGED`
