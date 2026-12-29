# Eliminate caller misuse across public crate APIs

## Goal

Close the remaining public-API and contract misuse gaps across nine `kodecs-*`
crates by making invalid states, silent unit/channel/direction mixups, unpoisoned
post-error reuse, and raw C-binding leaks unrepresentable or fail-closed at
compile time—shipping each crate as one independent, breaking semver step in
parallel.

Non-goals: introducing cross-crate wrapper or umbrella crates (per `VISION.md`);
modifying crates already hardened (`kodecs-pipewire`, `kodecs-v4l`, `kodecs-rtmp`,
`kodecs-srt`, `kodecs-mpegts`, `kodecs-h265` post-`#790`) or actively being
rewritten/ported (`kodecs-vaapi` in
[kodecs-vaapi-rewrite](/quest/m2/kodecs-vaapi-rewrite/README.md), `kodecs-h264`
in [rattle-port/kodecs-h264](/quest/m2/rattle-port/kodecs-h264/README.md));
adding new codecs, hardware backends, or runtime features.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Scope this epic to the nine crates with concrete, high-leverage
  compile-time or fail-closed misuse gaps** (`kodecs-alsa`, `kodecs-opus`,
  `kodecs-aac`, `kodecs-aec`, `kodecs-flv`, `kodecs-rtsp`, `kodecs-mp4`,
  `kodecs-nvenc`, `kodecs-yuv`) and place them in `m2` as nine fully parallel
  `[S]`/`[M]` child quests with zero `## Required` chains (rejected: bundling
  multiple crates into one `[L]` PR; also churning `kodecs-h264` while its
  Rattle port is in flight or `kodecs-mpegts` whose `Demux::drain()` is coupled
  to `step.rs` lookahead and TR 101 290 settling).
- ✅ **Break the six brand-new `0.1.x` crates (`kodecs-aac`, `kodecs-aec`,
  `kodecs-flv`, `kodecs-mp4`, `kodecs-rtsp`, `kodecs-yuv`) and unadopted
  `kodecs-alsa` now before `moq-dev/moq` depends on them**, while keeping
  `kodecs-opus` and `kodecs-nvenc` migrations small and verified against
  `moq-dev/moq` (rejected: adding permanent `_with_x` compatibility shims or
  keeping prose warnings in `llms.txt` and rustdoc).
- ✅ **Leave each crate's `Cargo.toml` version to `release-plz`** by landing
  each child with a conventional breaking commit title (`feat(<crate>)!:`) so
  each crate ships one clean breaking release, updating crate `README.md`,
  examples, harnesses, `demo/wasm` / `scripts/bench-size.sh` where affected,
  and root `README.md` / `llms.txt` in the same PR (rejected: manual version
  bumps in implementation PRs).
- ✅ **Keep proven Rattle MIR kernels intact unless a core contract itself
  causes the misuse** (such as `kodecs-opus`'s `multistream.rt` accepting empty
  packets and misaligned slices in `decode`). Whenever a child edits `.rt`
  sources, it runs `just rattle-prove` on Linux and commits the updated `mir/`
  records.
- ✅ **Audit confirmed no existing quest is undercut**: `kodecs-vaapi`'s
  binding-hiding and `anyhow` removal remain owned by
  [typed-api-and-shell.md](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md);
  `kodecs-nvenc`'s `Buffer::address()` and `Arc<CudaContext>` stay exposed
  because `moq-video` uses them for Vulkan/CUDA interop.

## Related

- [kodecs-alsa](/quest/m2/anti-misuse-apis/kodecs-alsa.md)
- [kodecs-opus](/quest/m2/anti-misuse-apis/kodecs-opus.md)
- [kodecs-aac](/quest/m2/anti-misuse-apis/kodecs-aac.md)
- [kodecs-aec](/quest/m2/anti-misuse-apis/kodecs-aec.md)
- [kodecs-flv](/quest/m2/anti-misuse-apis/kodecs-flv.md)
- [kodecs-rtsp](/quest/m2/anti-misuse-apis/kodecs-rtsp.md)
- [kodecs-mp4](/quest/m2/anti-misuse-apis/kodecs-mp4.md)
- [kodecs-nvenc](/quest/m2/anti-misuse-apis/kodecs-nvenc.md)
- [kodecs-yuv](/quest/m2/anti-misuse-apis/kodecs-yuv.md)
- [kodecs-vaapi typed API and shell](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md) - sibling hardware crate API narrowing
