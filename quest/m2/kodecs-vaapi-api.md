# [M] Return what callers need from VA-API encode and probe

## Goal

A `kodecs-vaapi` caller can tell a refused DMA-BUF layout from a failed encode,
knows whether an encoded picture is a keyframe without parsing it, and can ask
whether a driver decodes a given profile.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): ✅ plan the API gaps found
in SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

- `Encoder::encode_dmabuf` returns an untyped `anyhow` error. moq-video therefore
  treats any failure as an unsupported format and modifier, and copies through the
  CPU for the rest of that encoder's life (`encode/backend/vaapi.rs`). Return an
  error enum that separates a refused import from a failed encode.
- Return a struct with the bytes and a `keyframe` flag from the encode calls.
  moq-video scans every output for it.
- Let `decode::probe` take an optional profile. moq-video keeps its own copy of
  the profile mapping and an `offered()` function (`decode/backend/vaapi.rs`) for
  want of it.
- `Processor::resize` refuses a format the same untyped way. Give it the same enum.
- `Encoder::new` accepts a bitrate of zero. Take a `NonZeroU32`.

The rest of the crate's public functions keep `anyhow` here. These break the
public API, so they land with a `!` title. Check the result by building moq-video
against this branch with an untracked patch.

## Hosts

- linux - `just vaapi` needs an Intel or AMD GPU

## Related

- [Frames that stay valid](/quest/m2/kodecs-vaapi-frames.md) - the same crate's misuse
