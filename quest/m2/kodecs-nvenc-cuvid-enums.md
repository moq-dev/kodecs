# [S] Make NVDEC's driver-written enums safe to read

## Goal

No struct the NVDEC driver fills holds a Rust enum in `kodecs-nvenc`'s bindings, so
a value this crate does not know is an ordinary number instead of undefined
behavior.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit): ✅ plan the API gaps found
in SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

`bindgen.sh` already generates the NVENC enums as newtypes for this reason. It
skips `cuviddec.rs` and `nvcuvid.rs`, because generating them needs `cuda.h`, which
is not vendored. moq-video's NVDEC decoder takes a reference to a format struct
holding two of these enums. No driver is known to return an unlisted value today.

Supply `cuda.h` when generating, pinned by hash as the other inputs are, without
vendoring it unless its license allows. Regenerate both files as newtypes and check
that nothing else in them moves. This breaks the public API, so it lands with a `!`
title.

## Related

- [Move the NVDEC decoder here](/quest/m2/kodecs-nvenc-decoder.md) - reads these structs
