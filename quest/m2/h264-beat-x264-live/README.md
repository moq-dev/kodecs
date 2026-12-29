# Push kodecs-h264 live encoder past x264-veryfast (zero-delay)

## Goal

Push `kodecs-h264`'s zero-delay real-time encoder past `x264-veryfast` on both
BD-rate (PSNR, SSIM, VMAF) and encode speed across camera, screen, and slide
sources (`just compression`) using zero-delay coding tools—High profile
8x8 integer transform (`8x8dct`), intra-frame variance adaptive quantization
(AQ), and multi-reference / Long-Term Reference (LTR) P-frames—without adding
B-frames, multi-frame lookahead, or any frame buffering delay.

Non-goals: B-frame encoding, multi-frame lookahead / mb-tree, or offline VOD
modes (`VISION.md` scope guardrail); breaking 1..N-thread byte determinism or
introducing handwritten `unsafe` SIMD (keep conformance-critical emitters and
reconstruction kernels in proven `.rt`, heuristics/RDO in
`#[forbid(unsafe_code)]` Rust).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Sequence two focused `[M]` zero-delay encoder quality epics after
  [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) gives the
  post-Rattle baseline (`high-profile-8x8dct-and-aq.md` and
  `multi-ref-and-ltr.md`), keeping every tool strictly zero-delay and
  clean-room per `AGENTS.md` (rejected: stopping at beating OpenH264; tuning
  blind before post-Rattle `BENCHMARKS.md` numbers are measured).

Shared rules for every child quest:

- Strict clean room per `AGENTS.md`: ITU-T H.264 spec, papers, and permissive
  code (OpenH264, edge264) only—never read x264 or FFmpeg source.
- Keep emitters and pixel/transform kernels in proven `#![total]` /
  `#![never_panics]` `.rt` modules with `specs/Allows.antt` (`no_more` on
  hot kernels), and heuristics/search/RDO in `#[forbid(unsafe_code)]` Rust.
- Verify 1..N-thread byte identity, bit-exact reconstruction against
  `kodecs-h264::Decoder`, FFmpeg, and OpenH264 (`just reference`), and record
  before/after `just compression` BD-rate and speed tables in PR
  `## Validation`.

## Related

- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) - establishes the measured post-Rattle `kodecs-h264` BD-rate and speed baseline before tuning (required by each child quest)
- [high-profile-8x8dct-and-aq](/quest/m2/h264-beat-x264-live/high-profile-8x8dct-and-aq.md)
- [multi-ref-and-ltr](/quest/m2/h264-beat-x264-live/multi-ref-and-ltr.md)
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - completes the native-Rattle encoder foundation
