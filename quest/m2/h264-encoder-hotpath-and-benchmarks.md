# [M] Recover kodecs-h264 encoder hot-path overhead and benchmark multi-ref + bitrate sweeps

## Goal

Eliminate the avoidable per-frame allocations and wasted math introduced by
`#938` (`1823e4b9`) and `#939` (`478a641d`) in `kodecs-h264`'s encoder
(recovering the `+1.1%..+1.2%` Baseline/Main encode speed regression and
speeding up multi-ref and High), add multi-ref coverage to
`kodecs-h264-reference`'s variable-rate compression and encode benchmarks
(respecting `Mode::Live`'s one-frame buffer contract), audit `#951`'s rate
control and High's AQ / `slides-720p` live regression across all 6 sources, and
refresh `BENCHMARKS.md`.

Non-goals: B-frame encoding or multi-frame lookahead (out of scope per
`VISION.md`); bypassing `Mode::Live`'s one-frame VBV buffer guard in
`kodecs-h264-harness/src/kodecs.rs:195-201` without matching buffer budgets;
H.264 decode regression recovery (owned by
[h264-decode-perf-recovery](/quest/m1/h264-decode-perf-recovery.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Scope the `#938`/`#939`/`#951` H.264 encoder hot-path fixes, bitrate/multi-ref
  benchmark coverage, AQ evaluation, and `BENCHMARKS.md` refresh as an `m2` quest.**

1. **Eliminate `#939`'s per-frame Baseline/Main overhead**:
   - `kodecs-h264/src/encode/mod.rs:879-884`: stop allocating 52-entry
     `steps: Vec<Step>` (104 `exp2` + 260 `Quant::new` calls) and
     `qps: Vec<u8>` on every frame attempt when QP is uniform (Baseline, Main,
     or fixed-QP / disabled AQ). Compute/store a single `Step` on the stack for
     uniform QP and reuse buffers across RC retries.
   - `kodecs-h264/src/encode/bits.rs:91-93`: skip allocating `residual: Vec<[u32; 2]>`
     (626 `powf` + 626 `log2` calls) on `Profile::Main` frames where High-only
     `block4`/`block8` are never called.
   - `kodecs-h264/src/encode/macroblock.rs:163-178`: cache `Source::adapt`
     per-macroblock activity on `Source` (depends only on `src`, not `qp`)
     instead of allocating a 65 KB `Vec<f64>` and recomputing `log2` on every RC
     retry.
   - Investigate trimming `encode/macroblock/high.rs:135-178` redundant buffer
     copies/transforms to narrow High's `1.33x` slowdown vs Main.
2. **Fix `#938`'s multi-ref motion search bugs**:
   - `kodecs-h264/src/encode/macroblock/inter.rs:450, 528`: move
     `let skip = self.satd16(x, u32::MAX);` inside
     `ref_idx == 0 && mvp == predictors.skip && mvp != whole.1` so multi-ref
     (`4..16` refs) stops wasting 3–15 full 16×16 Hadamard SATDs per inter MB.
   - `kodecs-h264/src/encode/macroblock/inter.rs:330-336`: price CABAC `ref_idx`
     accurately for `Profile::Main`/`High` (truncated unary + adaptive bin-0
     context instead of CAVLC `ue()` giving `ref_idx = 0` and `1` equal cost at
     `refs == 2`).
3. **Close bitrate & multi-ref benchmark blind spots and audit AQ / `#951`**:
   - Note that `Mode::Live` in `kodecs-h264-reference/src/lineup.rs:64-75`
     enforces a one-frame VBV buffer, which `kodecs-h264-harness/src/kodecs.rs:195-201`
     intentionally rejects because `kodecs-h264` uses a one-second buffer.
     Do **not** bypass that guard; the sweeps already run every profile,
     High included, so instead add multi-ref (`max_num_ref_frames = 4`) rows to
     `kodecs-h264-reference`'s variable-rate / `just compression` sweep and
     multi-ref and variable-rate timing to `benches/encode.rs`, or
     explicitly add a matched-buffer mode if comparing against `Mode::Live`.
   - Run `just compression` across all 6 sources (`camera`/`screen`/`slides` at
     720p/1080p) to:
     - verify `#951`'s decaying `peak` RC heuristic did not regress camera
       motion bursts/pans or VBV adherence,
     - diagnose High's `slides-720p` live BD-rate drop (`-50.9%` Main → `-14.1%`
       High), and
     - measure AQ on vs off across PSNR/SSIM/VMAF; either fix AQ so it is a
       clear net win on live video or make it opt-in / remove it if it hurts
       PSNR/VMAF (`-1.4%`/`-1.2%` in `#939`).
   - Refresh `BENCHMARKS.md` on a controlled idle Linux host (`just bench-report`).
4. **Verification**:
   - Record before/after `just bench origin/main` (1/2/4/8 threads, Baseline,
     Main, High, and multi-ref) and `just compression` tables in PR
     `## Validation`.
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run controlled x86-64 `just bench`, `just compression`, `just bench-report`, `just reference`, `just ci`, and `just rattle-package`.
- x86_64 - reproduce and refresh `BENCHMARKS.md` x86-64 encoder numbers.

## Related

- [h264-decode-perf-recovery](/quest/m1/h264-decode-perf-recovery.md) - open `m1` H.264 decode regression
- [h264-live-rate-control-idr-burst](/quest/m1/h264-live-rate-control-idr-burst.md) - `m1` live IDR budgeting in the same `encode/rate.rs`; audit `#951`'s `peak` heuristic on top of it
- [h264-h265-parser-oom-atomicity](/quest/m1/h264-h265-parser-oom-atomicity.md) - `m1` parser/encoder OOM atomicity fixes
