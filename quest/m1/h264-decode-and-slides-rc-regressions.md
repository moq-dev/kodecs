# [M] Fix H.264 decode slowdown and slides rate-control regression

## Goal

Recover `kodecs-h264`'s post-Rattle-port decode performance regression (+33–78%
slower in `BENCHMARKS.md` after `#837`/`#899`) back to pre-port parity
(matching or beating OpenH264 and staying competitive with FFmpeg) without
changing bit-exact 99/99 ITU-T H.264.1 conformance output, and fix the
Constrained Baseline `slides-1080p/6000k` rate-control quality inversion
(PSNR `51.01 dB -> 48.07 dB` at ~2.2 Mbps) reproduced on `#933`.

Non-goals: relaxing bit-exact conformance or introducing handwritten `unsafe`
SIMD; blocking the already-open `m2/h264-beat-x264-live` encoder frontier PRs
(`#938`, `#939`); fixing `x86_64` binary-size bloat from crate-wide
`avx2 = true` (owned by
[bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) via
`avx2-roots`).

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` 24h audit):

- ✅ Plan [#937](https://github.com/moq-dev/kodecs/issues/937) as an `m1` quest
  (ahead of `m2`) and add the `AGENTS.md` rule requiring before/after `swole`
  speed checks on codec hot-path PRs, without gating already-open `#938` and
  `#939` behind it (rejected: blocking `#938`/`#939`; omitting the `AGENTS.md`
  benchmarking rule).

1. **Bisect and recover H.264 decode speed (`894d2e3f..4478b62b`)**:
   - Reproduce the `#933` decode slowdown on a controlled x86-64 Linux host
     (`BA1_FT_C` 39.5 → 70.2 ms, `nvenc-camera-baseline-720p` 67.2 → 111.7 ms,
     `nvenc-camera-high-1080p` 210.4 → 280.7 ms) and bisect across the
     H.264 Rattle-port commits (`#837`, `#900`, `#904`, `#899`) to pinpoint the
     exact regressing commit(s) and hot functions (e.g., per-MB boundary copies,
     CABAC/CAVLC state passing, slice-loop overhead, or I-cache pressure from
     generated code).
   - Fix the bottlenecks inside `kodecs-h264`'s Rattle core / thin shell while
     keeping `.rt` modules `#![total]`, `#![never_panics]`, `no_more`, and free
     of `unsafe`.
   - File upstream `kixel-ai/snek` issues (naming crate, PR, hot function, and
     measured gap) for any remaining `mir2rs` codegen or calling-convention
     bottleneck that cannot be solved cleanly in `kodecs-h264`.
2. **Fix the Constrained Baseline `slides-1080p/6000k` rate-control inversion**:
   - Identify why raising the Constrained Baseline target bitrate on
     `slides-1080p` from `3000k` (`57.21 dB` at `2175 kbit/s`) to `6000k`
     (`48.07 dB` at `2229 kbit/s`, down from `51.01 dB` previously) degrades
     quality without spending the available bitrate.
   - Fix the rate-control bug in `kodecs-h264/src/encode/rate.rs` (preserving
     1..N-thread deterministic byte output and level `MinCR` caps) and add a
     still/slide rate-control regression test verifying higher target bitrates
     do not invert quality.
3. **Verification & measurements**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records if `.rt`/`.antt` changed.
   - Verify before/after decode timing (`just bench` / decode benchmark across
     `BA1_FT_C`, `HCAFR4_HHI_A`, `nvenc-camera-baseline-720p`, and
     `nvenc-camera-high-1080p`) and `just compression` on `slides-1080p`
     (`3000k` and `6000k`), recording the measured improvements in PR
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

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - reclaims `x86_64` H.264 binary size bloat via `avx2-roots`
- [h264-beat-x264-live](/quest/m2/h264-beat-x264-live/README.md) - parallel `m2` encoder quality quests
