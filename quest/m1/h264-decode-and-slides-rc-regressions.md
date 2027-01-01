# [M] Recover H.264 decode performance after Rattle ports

## Goal

Recover `kodecs-h264`'s post-Rattle-port decode performance regression (+33–78%
slower in `BENCHMARKS.md` after `#837`/`#899`) back to pre-port parity
(matching or beating OpenH264 and staying competitive with FFmpeg) while preserving bit-exact 99/99 ITU-T H.264.1 conformance output. The
Constrained Baseline `slides-1080p/6000k` rate-control inversion is fixed in PR
#951, while this quest remains open for the decode regression.

Non-goals: relaxing bit-exact conformance or introducing handwritten `unsafe`
SIMD; blocking the encoder frontier PRs (`#938`, `#939`); fixing `x86_64`
binary-size bloat from crate-wide `avx2 = true` (owned by
[adopt-snek-v0-3-0-codegen](/quest/m2/rattle-advanced-features/adopt-snek-v0-3-0-codegen.md) via
`avx2-roots`).

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` 24h audit):

- ✅ Plan [#937](https://github.com/moq-dev/kodecs/issues/937) as an `m1` quest
  (ahead of `m2`) and add the `AGENTS.md` rule requiring before/after `swole`
  speed checks on codec hot-path PRs, without gating already-open `#938` and
  `#939` behind it (rejected: blocking `#938`/`#939`; omitting the `AGENTS.md`
  benchmarking rule).

Decided 2026-12-31 (agent, PR #951):

- ✅ Split the completed slides rate-control fix into PR #951 and retained
  this quest for decode recovery after the local proof-carrying wrapper was
  rejected. The remaining generated-code gap is tracked by
  [kixel-ai/snek#846](https://github.com/kixel-ai/snek/issues/846).

1. **Bisect and recover H.264 decode speed (`894d2e3f..4478b62b`)**:
   - The historical bisect localizes the slowdown to `7787a478` (`#837`, decoder
     entropy, macroblock, picture, and state ports) and `ff145dd4` (`#899`,
     slice decoding and decoder coordination), with `78bfd9b9` (`#900`, encoder
     reconstruction and SIMD) in the surrounding Rattle-port range. The affected
     generated hot paths are CABAC/CAVLC residual parsing, macroblock
     reconstruction, motion-compensation/interpolation, and slice coordination.
     A proof-carrying fast-kernel wrapper could not be proved from the existing
     `Area` invariants because they do not establish exact 4/8/16 block widths and
     footprints. The remaining `mir2rs` gap is tracked in snek #846 with the
     measured clip deltas. The target is the pre-port timing on a controlled
     x86-64 Linux host: `BA1_FT_C` 39.5 ms (70.2 after the ports),
     `nvenc-camera-baseline-720p` 67.2 ms (111.7), and
     `nvenc-camera-high-1080p` 210.4 ms (280.7).
   - Fix the bottlenecks inside `kodecs-h264`'s Rattle core / thin shell while
     keeping `.rt` modules `#![total]`, `#![never_panics]`, `no_more`, and free
     of `unsafe`.
   - File upstream `kixel-ai/snek` issues (naming crate, PR, hot function, and
     measured gap) for any remaining `mir2rs` codegen or calling-convention
     bottleneck that cannot be solved cleanly in `kodecs-h264`.

2. **Verification & measurements**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records if `.rt`/`.antt` changed.
   - Verify before/after decode timing (`just bench` / decode benchmark across
     `BA1_FT_C`, `HCAFR4_HHI_A`, `nvenc-camera-baseline-720p`, and
     `nvenc-camera-high-1080p`), recording the measured improvements in PR
     `## Validation` (and refreshing `BENCHMARKS.md` if run on a controlled
     idle host).
   - Run `nix develop --command just ci`, `just reference` (99/99 bit-exact
     ITU-T H.264.1 conformance), and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, controlled x86-64 decode/compression benchmarks, `just reference`, `just ci`, and `just rattle-package`.
- x86_64 - reproduce and verify the x86-64 decode timing numbers from `BENCHMARKS.md`.

## Closes

- [#937](https://github.com/moq-dev/kodecs/issues/937)

## Related

- [adopt-snek-v0-3-0-codegen](/quest/m2/rattle-advanced-features/adopt-snek-v0-3-0-codegen.md) - reclaims `x86_64` H.264 binary size bloat via `avx2-roots`
- [kixel-ai/snek#846](https://github.com/kixel-ai/snek/issues/846) - tracks the remaining generated `mir2rs` decoder gap after the bisected Rattle ports
