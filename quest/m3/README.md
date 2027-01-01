# After m2

## Goal

Expand `kodecs`'s existing hardware video backends with ready-to-design codec
capabilities demanded by `VISION.md` and downstream `moq-dev/moq`: NVIDIA Ada+
AV1 hardware encoding in `kodecs-nvenc` (`moq-dev/moq#12147`) and Vulkan Video
H.264/H.265 hardware decoding in `kodecs-vkvideo` over the shared proven
`kodecs-h264` and `kodecs-h265` DPBs.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Plan ready-to-design hardware codec expansions (`nvenc-av1-encode.md`,
  `vkvideo-h264-h265-decode.md`) in `m3`, while keeping unshaped multi-crate
  `VISION.md` pillars—the 6 non-Linux audio/capture backends (CoreAudio,
  WASAPI, AAudio, AVFoundation, MediaFoundation capture, Camera2), software
  AV1/VP9 decoders, and direct native/C-ABI FFI via `mir2llvm`—out of `quest/`
  until dedicated `/quest-brainstorm` sessions design their crate boundaries,
  hardware CI strategy, and upstream dependencies (rejected: dumping unshaped
  `[XL]` starter quests into `quest/` now; deferring `nvenc` AV1 encode and
  `vkvideo` decode indefinitely).
