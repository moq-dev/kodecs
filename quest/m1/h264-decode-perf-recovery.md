# [M] Recover H.264 decode performance after Rattle ports

## Goal

Recover the remaining `kodecs-h264` decode regression across the Rattle ports
(originally +33–78% in [#937](https://github.com/moq-dev/kodecs/issues/937)) back to pre-port parity
(matching or beating OpenH264 and staying competitive with FFmpeg) while preserving bit-exact 99/99 ITU-T H.264.1 conformance output. The
Constrained Baseline `slides-1080p/6000k` rate-control inversion is fixed in PR
#951, while this quest remains open for the decode regression.

Non-goals: relaxing bit-exact conformance or introducing handwritten `unsafe`
SIMD; or fixing `x86_64` binary-size bloat from crate-wide `avx2 = true`
(already resolved via `avx2 = "leaves"` and `avx2-roots` in `#996`).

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
  rejected. The remaining generated-code gap was filed in
  [kixel-ai/snek#846](https://github.com/kixel-ai/snek/issues/846).

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Rename from `h264-decode-and-slides-rc-regressions.md` to
  `h264-decode-perf-recovery.md` and track both local `.rt`/shell wins (using
  [split-h264-decode-bench-for-swole-sim](/quest/m1/split-h264-decode-bench-for-swole-sim.md)
  for deterministic `swole sim` profiling) and upstream `mir2rs` follow-ups
  from `kixel-ai/snek` PR `#879` (`quest/m21/spike-mir2rs-h264-decode-perf.md`,
  which closed `kixel-ai/snek#846`).

Decided 2027-01-01 (agent, [PR #1019](https://github.com/moq-dev/kodecs/pull/1019)):

- ✅ Include the earlier deblocking and intra prediction port
  [#806](https://github.com/moq-dev/kodecs/pull/806) in the bisect. Across
  `b7e2e550..a3376763`, retired user instructions per whole stream rose from
  830M to 1,360M on BA1, 1,365M to 2,105M on the 720p capture and 3,894M to
  5,641M on the 1080p capture (Ryzen 9 9950X, eight alternating samples).
  The [Snek study](https://github.com/kixel-ai/snek/blob/dfdf0478116bb990dfed7535e1946c4187e2ffc8/docs/mir2rs-h264-decode.md)
  starts after that port. PR #1019 maps strength masks directly to filter
  limits, transposes in 16-bit lanes and uses fixed inverse scans for 4×4
  coefficients. This took BA1 from 1,486M to 1,192M user instructions per
  stream on the same host, still above 806M at `894d2e3f`. Keep this quest
  and #937 open until the remaining gap is closed.

1. **Recover the remaining decode time**:
   - Compare against both `894d2e3f` and current main on the same host.
     Reprofile deblocking (including separate Cb and Cr passes), CABAC/CAVLC
     residual parsing, macroblock reconstruction, motion compensation and
     slice coordination. Include `7787a478` (#837) and `ff145dd4` (#899)
     when isolating the later ports.
     A proof-carrying fast-kernel wrapper could not be proved from the existing
     `Area` invariants because they do not establish exact 4/8/16 block widths and
     footprints. Retain those checks.
     Use `swole sim` / `swole inspect` on `kodecs-h264-harness --bench decode`
     (once
     [split-h264-decode-bench-for-swole-sim](/quest/m1/split-h264-decode-bench-for-swole-sim.md)
     lands) to separate local `.rt`/shell fixes from upstream `mir2rs` codegen
     fixes. The target is the pre-port timing on a controlled x86-64 Linux
     host: `BA1_FT_C` 39.5 ms (70.2 after the ports),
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

- [split-h264-decode-bench-for-swole-sim](/quest/m1/split-h264-decode-bench-for-swole-sim.md) - splits pure-Rust clip decode benches into `kodecs-h264-harness` for deterministic `swole sim` / `swole inspect`
- [kixel-ai/snek#894](https://github.com/kixel-ai/snek/pull/894) - profiling study for the later ports
- [kixel-ai/rattle#257](https://github.com/kixel-ai/rattle/issues/257) - specialize eight-byte interleaves
- [kixel-ai/snek#977](https://github.com/kixel-ai/snek/issues/977) - investigate lowering half-register shuffles in `mir2rs`
