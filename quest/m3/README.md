# After m2

## Goal

1. Expand `kodecs`'s existing hardware video backends with ready-to-design
   codec capabilities demanded by `VISION.md` and downstream `moq-dev/moq`:
   NVIDIA Ada+ AV1 hardware encoding in `kodecs-nvenc` (`moq-dev/moq#12147`)
   and Vulkan Video H.264/H.265 hardware decoding in `kodecs-vkvideo` over the
   shared proven `kodecs-h264` and `kodecs-h265` DPBs.
2. Complete the repo-wide migration off hand-written Rust onto native Rattle
   and `snek` (while continuing to publish offline crates.io packages via
   `snek`/`mir2rs`) across three epics gated on `m2` and verified upstream
   `kixel-ai/rattle` / `kixel-ai/snek` capabilities:
   - [retire-rust-shells](/quest/m3/retire-rust-shells/README.md): retire the
     remaining thin Rust crate-surface shells across all 13 pure crates, move
     `kodecs-srt`/`kodecs-webrtc` crypto/DTLS onto `kixel-ai/rind` + native
     Rattle, and migrate `site/wasm` and `demo/wasm` from `wasm-bindgen` to
     `snek js`.
   - [hw-rattle-drivers](/quest/m3/hw-rattle-drivers/README.md): rewrite the
     OS/GPU driver FFI layers of all 9 hardware/OS crates into pure native
     Rattle zero-header FFI published via `snek`/`mir2rs`.
   - [rattle-harnesses-and-fuzz](/quest/m3/rattle-harnesses-and-fuzz/README.md):
     migrate all 6 harness/reference crates, 66+ `cargo-fuzz` targets, `klaw`
     models, and `swole` benchmarks to native Rattle.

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

Decided 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite):

- ✅ Plan the complete Rust-retirement epics in `m3` (`retire-rust-shells/`,
  `hw-rattle-drivers/`, `rattle-harnesses-and-fuzz/`) with explicit `## Waiting`
  gates on the six verified upstream issues
  ([kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240),
  [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241),
  [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932),
  [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933),
  [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934),
  [kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935)), while
  separating unblocked Phase-1 pure-logic and hardware portable-core ports into
  `m2` so agents can start immediately.
