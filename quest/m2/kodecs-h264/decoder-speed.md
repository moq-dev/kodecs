# [L] Beat ffmpeg's decoder on single-core speed

## Goal

Profile kodecs-h264 against ffmpeg's `h264` and OpenH264 on the harness's benchmark
clips, and close the gap to ffmpeg, then pass it: SIMD and assembly kernels
for the hot paths, less control-code overhead, and memory layout. Each change
keeps output bit-exact and every proof passing, and reports its effect.

## Plan

- Decided 2026-12-21 (maintainer, `/quest-plan` audit): ✅ this runs after the
  encoder, so it moved from `m1` to `m2`
  (rejected: keeping it first).
- Decided 2026-12-23 (maintainer, `/quest-yolo`): ✅ stop arm64 speed work, where
  kodecs-h264 passes ffmpeg on six of eight clips and trails by at most 1.04
  (rejected: another step for the two clips behind). Native x86_64 was measured
  before choosing more work: step 10 below.
- No fixed bar (maintainer, 2026-11-28): ffmpeg is the number to beat, and
  OpenH264 is the comparison for what kodecs-h264 replaces.
- Decided 2026-12-14 (maintainer, `/quest-run`, pre-start advice): ✅ reorder
  the next steps around current profiles (deblocking setup, per-macroblock
  clearing, and Baseline CAVLC linear lookup before further hand-written SIMD),
  prefer safe SIMD where possible respecting the Verus freeze outside `mc.rs`
  and existing encoder/proof contracts, and drop AVX-512 and SVE2 from scope,
  superseding the 2026-11-28 `Kernels` line's AVX-512 and SVE2 targets in
  [kodecs-h264/README.md](/quest/m2/kodecs-h264/README.md) (rejected: keeping
  the earlier kernel-first order and AVX-512/SVE2 targets). Preserve bit-exact
  comparisons, separately landed measured steps, and the end goal.
- Where the incumbents leave room, to check against profiles before relying on
  it: OpenH264's decoder kernels are mostly SSE2 and SSSE3 with little AVX2 and
  its NEON is basic; ffmpeg's H.264 kernels are mostly SSE2-era too. Focus
  SIMD on AVX2/SSE2 (x86_64) and NEON (arm64). Vectorize independent lines or
  planes; keep adjacent edges ordered because a strong edge can change q2, the
  next edge's p1.
- Where [moq-dev/kodecs#202](https://github.com/moq-dev/kodecs/pull/202) left it
  (Apple M4, one core, swole wall time per 60-frame clip): kodecs-h264 runs 1.3
  (CAWP1_TOSHIBA_E, 132 ms against 99) to 2.3 (x264 Baseline 720p, 136 ms against
  58) times slower than ffmpeg, from 2.1 to 6.7 before it, and passes OpenH264 on
  CAWP1_TOSHIBA_E and the x264 Main screen capture. It added portable safe-Rust
  kernels the compiler vectorizes (luma and chroma motion compensation at every
  width, the deblocking filter's lines in lanes) checked against their
  scalar twins, fixed-width weighted prediction, and NEON and SSE2 only for the
  deblocking filter's byte transposes. Profiles (Instruments, x264 Main 720p): deblocking
  about 27% (half the per-edge filter, half bS and per-edge setup), CABAC 27%,
  motion compensation about 20% (the reference rows' loads lead, so prefetching
  is next there), transforms 7%; on CAWP1_TOSHIBA_E, CABAC's significance map
  alone is 28%.
- [Deblocking](https://github.com/moq-dev/kodecs/pull/276) follows the
  [decision to land measured steps separately](https://github.com/moq-dev/kodecs/pull/202#issuecomment-7493928842).
  On x86_64, the edge filter and row setup took 19% and 9% of simulated
  cycles on x264 camera Main 720p. Branchless strong filtering and sharing
  coded-block checks across inner edges reduced whole and packetized decode
  by 4.6% in `swole sim`. Compiling the portable filter for AVX2 on top of
  branchless selection gave no clear whole-clip wall-time win. Keep the
  existing AVX2 16-wide luma motion compensation.
- On x86_64, [precomputing clipping limits and writing vertical chroma pairs
  directly](https://github.com/moq-dev/kodecs/pull/287) cut simulated cycles
  by 1.2–1.7% on x264 camera Baseline and Main 720p, whole and packetized.
  The edge filter took 15% on Main. For chroma, compare native time too.
  The previous full inverse transpose added overlapping stack stores and
  reloads on x86_64 that instruction counts missed.
- [Sharing chroma edge setup and simplifying weak and strong filtering](https://github.com/moq-dev/kodecs/pull/303)
  cut simulated cycles by 3.1% on x86_64 for x264 camera Main 720p.
  Deblocking row setup now leads at 8.7%, followed by memory clearing
  at 8.1%, luma edge filtering at 7.9% and chroma motion compensation at
  7.6%. Profile again before choosing the next step. Keep using the scalar
  line filter as an independent check. The kernel sets select luma motion
  compensation only, so any new SIMD variant needs its own forced comparison.
- [CAVLC lookahead](https://github.com/moq-dev/kodecs/pull/374) took 10.7%
  of Callgrind instructions on x86_64 x264 camera Baseline 720p, compared
  with 2.1% for the VLC scan. Reading a three-byte window cut whole-clip
  instructions by 9.5% and the CAVLC kernel's by 19.9%. Native timings on
  the shared host were noisy. Re-profile before changing the lookup tables.
- [Sharing motion comparisons across uniform deblocking edges](https://github.com/moq-dev/kodecs/pull/413)
  cut x86_64 simulated cycles on x264 camera Baseline and Main 720p by
  0.7–1.6%, whole and packetized. On Main, row setup fell from 8.8% to
  7.5%. Memory clearing now leads at 8.2% whole and 9.3% packetized,
  followed on whole clips by luma edge filtering and chroma motion
  compensation at 7.9% and 7.8%. On ARM64 Linux, whole-clip time fell by
  2.2% on camera Baseline, 1.6% on camera Main and 5.5% on screen Main.
  Camera High 1080p was inconclusive. Keep checking B pictures: skipped
  blocks can derive different vectors but often end up uniform.
- [Reusing macroblock payloads](https://github.com/moq-dev/kodecs/pull/418)
  cut x86_64 simulated cycles by 10.1–10.8% on x264 camera Baseline and
  Main 720p, whole and packetized. Both parsers reset inferred syntax and
  counts only. For DC-only blocks, reconstruction must ignore old AC levels.
  Incomplete macroblocks accounted for just 551 extra CAVLC parses and
  573 extra CABAC parses per 216,000 macroblocks at 1200 bytes per packet.
  On whole Baseline, `cavlc::vlc` now takes 4.85% of simulated cycles. On
  whole Main, deblocking including inlined filters takes 22.8%, inter block
  prediction 8.9% and the 4x4 inverse transform and add 6.4%.
- Profile-driven order next, landing each measured step separately and
  re-profiling before moving on:
  1. ✅ [Indexing CAVLC codes by their first byte](https://github.com/moq-dev/kodecs/pull/423)
     cut simulated cycles on x86_64 x264 Baseline 720p by 2.0% on camera and
     5.9–6.1% on screen, whole and packetized. On whole clips, `cavlc::vlc`
     fell from 4.85% to 2.89% of cycles on camera and from 10.93% to 4.95% on
     screen. In five alternating pairs, median screen decode time fell 8.1%
     whole and 9.0% packetized. Camera timings were noisy. Deblocking including
     inlined filters now takes 25.9% on whole camera Baseline.
  2. ✅ [Pixel kernels](https://github.com/moq-dev/kodecs/pull/485) cut x86_64
     simulated cycles by 10.0–15.5% over eight clips, whole and packetized.
     Over seven alternating pairs, median whole-clip time fell 7.7–13.0% on
     x86_64 (Xeon 6973P) and 7.8–9.9% on arm64 (Neoverse V3). ffmpeg is still
     1.6 to 1.9 times faster on x86_64, from 1.8 to 2.1 before.
     - Inverse transforms in SSE2 and NEON, still in 32-bit lanes so damaged
       input decodes the same. The compiler vectorizes neither pass once a
       transpose sits between them.
     - Chroma motion compensation filters each row once and skips the taps a
       whole-sample vector does not need, in portable Rust.
     - Weak deblocking in portable u8 lanes, Cb and Cr together. bS 4 keeps
       wider sums.
     - Read the disassembly as well as the counts: `chunks_exact` divides, and
       arrays of lines spilled to the stack stall when reloaded, which
       simulated cycles do not show.
  3. ✅ [CABAC residual decoding](https://github.com/moq-dev/kodecs/pull/491) cut
     x86_64 simulated cycles by 7.2–7.5% on x264 screen Main 720p, 2.7–3.0% on
     x264 camera Main 720p, 9.9% on CAWP1_TOSHIBA_E, and 11.2% and 12.5% on
     scratch x264 camera clips of 20 Mb/s Main 720p and 40 Mb/s High 1080p. Over
     nine pairs on arm64 (Neoverse V3), median time fell 4.2–9.8% on the two
     Main clips and 14.5–18.8% on the 20 and 40 Mb/s ones. On x86_64 (Xeon
     6973P), ffmpeg is still 1.5 to 1.6 times faster on the Main clips and 1.3
     to 1.4 at high bitrates.
     - At high bitrates CABAC residuals took 39–44% of cycles, and still take
       32–37%. Profile those streams too: the harness's clips stop at 5 Mb/s.
     - The engine's registers stay in a local copy for a whole block, and one
       table load gives a bin's ranges and next contexts. An out-of-line call
       borrowing that copy puts it back in memory.
     - Check that the compiler keeps a sign as a select: simulated cycles do not
       show the mispredicted branch it made.
     - A branchless significance map took 26% more instructions in residual
       decoding for no clear win in time.
  4. ✅ [Boundary strengths, stored motion, Intra 4x4 and 8x8, and coefficient
     scaling](https://github.com/moq-dev/kodecs/pull/499) cut x86_64 simulated
     cycles by 4.2–12.6% over eleven clips. Over nine pairs on arm64
     (Neoverse V3), median time fell 4.4–12.7%, and over seven on x86_64
     (Xeon 6973P) 9–17%. ffmpeg is still 1.3 to 1.6 times faster on x86_64's
     harness clips and up to 1.1 at high bitrates. On arm64 kodecs-h264 passes it
     at 20 and 40 Mb/s and on screen Main, and trails by 1.2 to 1.4 on camera
     Main, Baseline, and High 1080p.
     - Each took per-block or per-sample branches out: boundary strengths are
       bit masks of a whole macroblock, an Intra row is a window of its
       filtered neighbours, and scaling visits all 16 coefficients in lanes.
       Mispredicted branches fell by 17–33%, which time shows more than
       simulated cycles do.
     - Writing coefficients one at a time and then loading four stalled, another
       cost simulated cycles do not show.
     - Vectors stay 16-bit from the motion predictor to the stored picture, and
       an unused list's are zero, which boundary strengths rely on.
  5. ✅ [Luma and chroma interpolation, weighting, residuals, and direct
     prediction](https://github.com/moq-dev/kodecs/pull/500) cut x86_64 simulated
     cycles by 10.0–21.3% over eleven clips. Over seven pairs on arm64 (Neoverse
     V3), median time fell 10–20%, and over five on x86_64 (Xeon 6973P) 9–23%.
     On arm64 ffmpeg is now level on camera Main, 1.2 times faster on camera
     Baseline and High 1080p, 1.5 on screen High 1080p, and slower at 20 and
     40 Mb/s. On x86_64 it is still 1.3 to 1.5 times faster on camera clips, 1.8 on screen High 1080p, and 1.1 at
     high bitrates.
     - kodecs-h264 ran 1.9 times ffmpeg's instructions on camera Main, and about as
       many mispredicted branches on arm64, so instructions are the lever there.
     - Luma motion compensation led once its ten symbols were added up. Sum a
       profile by stage before ranking it.
     - Transposing a macroblock once for luma deblocking could save about 1% at
       most: a macroblock filters 1.6 vertical luma edges on camera Main, and
       both transposes of each take 2.3% of instructions. Not tried.
     - Explicit byte lanes for both edge filters saved 0.4% on camera Main for 300
       lines, so they were dropped: the compiler already vectorizes them well.
     - CABAC residuals take about as many instructions as ffmpeg's at 20 Mb/s.
       Allowing BMI2 there saves about 3% of them.
     - Building everything for x86-64-v3 saves about 7%, so a wider baseline
       alone doesn't close the gap.
  6. ✅ [What surrounds each inter prediction](https://github.com/moq-dev/kodecs/pull/502)
     cut x86_64 simulated cycles by 2.9–20.9% over eleven clips, most on screen
     High 1080p. Over seven pairs on arm64 (Neoverse V3), median time fell
     2.2–20.7%. There kodecs-h264 now beats ffmpeg on camera Main too, and
     trails by 1.07 on camera High 1080p, 1.13 on camera Baseline, and 1.16 on
     screen High 1080p. x86_64 was too busy for native times.
     - The kernels' contract is checked once a block, over the whole footprint,
       and Verus proves each step stays within it. The second prediction
       averages into the picture. Overhead fell from about 760 instructions a
       block to 360, to ffmpeg's 180.
     - Deriving vectors cost as much as predicting from them: 760 instructions a
       partition, now about 440, by looking at each neighbour once.
     - Time portable kernels on arm64 before trusting x86_64's counts. Making
       averaging a run-time flag kept the compiler from vectorizing portable
       chroma, 3.8 times slower at 8 wide. AVX2's own chroma kernel hid that,
       and arm64 ran up to 11% slower until it became a const parameter.
  7. ✅ [Deblocking setup, boundary strengths, and storing a
     macroblock](https://github.com/moq-dev/kodecs/pull/512) cut x86_64
     simulated cycles by 1.7–5.4% over eleven clips, most on camera. Over seven
     pairs on arm64 (Neoverse V3), median time fell 0.9–3.2%. There ffmpeg is
     still 1.10 times faster on camera Baseline, 1.07 on screen High 1080p, and
     1.05 on camera High 1080p. x86_64 was too busy for native times.
     - Deblocking fell from 25% to 20% of camera Main's old cycles. One check
       covers an edge, in safe Rust: the compiler drops the check of each row
       only where the row's number is a literal and the stride a `u32`, so no
       product can overflow.
     - Pass a small struct by value. Written a field at a time and loaded as a
       vector, an edge's inputs stalled, which simulated cycles do not show.
     - State only the parser reads is one struct a macroblock, so one check
       covers it. A skipped macroblock stores constants.
  8. ✅ [What surrounds parsing and reconstructing a
     macroblock](https://github.com/moq-dev/kodecs/pull/517) cut x86_64
     simulated cycles by 1.9–8.8% over eleven clips, most on camera. Over seven
     pairs on arm64 (Neoverse V3), median time fell 1.6–5.1% on seven clips and
     not measurably on screen High 1080p. There ffmpeg is still 1.07 times
     faster on screen High 1080p and 1.05 on camera Baseline, level on camera
     High 1080p, and slower elsewhere. x86_64 was too busy for native times.
     - Look neighbours up once: both components of a vector difference share
       theirs, and `coded_block_flag` contexts are a grid of bits.
     - Match on a partition's shape to fill its blocks. For loops over rows it
       cannot count, the compiler sets up addresses at length.
     - Clear and copy levels only for blocks that hold some.
     - Callgrind writes its instruction dump's relative addresses in decimal.
       Read as hex, they blamed the wrong instructions.
     - Compare with ffmpeg by hardware counters: Callgrind limited to one
       function misses some of its kernels, 385M instructions on camera Main
       against the counters' 430M.
  9. ✅ [Chroma motion compensation in NEON](https://github.com/moq-dev/kodecs/pull/519),
     as AVX2 already had. Over seven pairs on arm64 (Neoverse V3), median time
     fell 1.6–4.2% on six clips, 1.0% at 40 Mb/s, and not measurably at 20 Mb/s.
     There kodecs-h264 now passes ffmpeg on camera High 1080p too, and trails
     only on screen High 1080p, by 1.04, and camera Baseline, by 1.01. x86_64
     runs the same code as before.
     - Most of the gain is multiplying bytes straight into 16-bit sums, which
       SSE2 cannot: 29% off the 8-wide kernel, against 10% for the same loop in
       16-bit lanes, which is likely why step 5 gained nothing from 128-bit
       lanes.
     - Its speed hangs on the order the compiler sums the four products in:
       equivalent sources ran up to 21% slower 8 wide and 60% slower 4 wide. Run
       the `kernels` bench after touching it, tidying included.
  10. ✅ [Native x86_64 times and a profile](https://github.com/moq-dev/kodecs/pull/523),
     measured before choosing more work, on a Ryzen 9 9950X. Median of 8 to 24
     alternating pairs, each the best of three decodes, counting only pairs where
     the other hardware thread was quiet. A lead under 1 means kodecs-h264 is
     faster:

     | Clip | ffmpeg's lead, before step 6 | now | Time, steps 6 to 8 |
     |---|---:|---:|---:|
     | x264 screen High 1080p | 1.6 | 1.2 to 1.4 | −18% to −21% |
     | x264 camera High 1080p | 1.39 | 1.18 | −14% |
     | x264 camera Baseline 720p | 1.36 | 1.14 | −17% |
     | x264 camera Main 720p | 1.21 | 1.01 | −16% |
     | NVENC camera Main 720p | 1.17 | 1.00 | −15% |
     | 40 Mb/s camera High 1080p | 1.01 | 0.94 | −7% |
     | 20 Mb/s camera Main 720p | 1.00 | 0.93 | −8% |
     | x264 screen Main 720p | 1.03 | 0.92 | −10% |

     kodecs-h264 runs 1.2 to 1.4 times ffmpeg's instructions on every clip.
     Mispredicted branches are fewer, but for 13% more on camera Baseline. The
     three clips behind, by stage, where matching ffmpeg would save at most:

     | Stage | Screen High | Camera High | Camera Baseline |
     |---|---:|---:|---:|
     | Allocating and clearing pictures | 12% | 5% | 1% |
     | Residual parsing and transforms | 6% | 8% | 13% |
     | Motion compensation | 8% | 0% | 1% |
     | Intra prediction | 1% | 3% | 2% |

     Deblocking is level or ahead, and syntax with motion vectors at most 3%
     behind.
     - Both High clips allocate 39 pictures to decode 60, against 2 on camera
       Baseline and Main: `recycle` drops a buffer shown while it is still a
       reference. Each new one costs page faults and cold memory, which
       instruction counts miss. Nothing about it is specific to x86_64. An
       earlier fix of the picture pool and per-picture resets saved 0.13% of
       instructions and no measurable time, on clips not recorded here, so time
       the High clips first.
     - Transforms, with the code that calls them, take nearly 3 times ffmpeg's
       instructions, and CAVLC and CABAC residuals about twice.
- For any further kernel, prefer safe SIMD or vectorized Rust. Respect the
  [Verus freeze](/quest/m2/kodecs-h264/README.md) outside `mc.rs`: do not add
  new raw-pointer `unsafe` kernel call contracts outside `mc.rs`; value-level
  `#[target_feature]` intrinsics operating on arrays/slices (like
  `transform/simd.rs`) are allowed when tests force each variant and compare it
  bit for bit with its scalar twin. Keep the `kernels` fuzz target for the luma
  motion compensation filters and blend in `mc::Kernels`. Preserve every
  `crate::decode` contract `kodecs-h264/src/encode` imports (notably `tables`
  for CAVLC, `deblock`, `mc`, `state::Mbs`, and `transform`). Keep using the
  per-kernel benches and the whole and packetized clip benches, and compare
  every enabled set bit for bit.
- Beyond kernels: fewer
  branches in macroblock-type dispatch, and prefetching reference blocks a
  macroblock ahead. Check the profile before changing the pipeline for
  lookahead. Motion vectors become available just before prediction and
  partial input must still retry at most one macroblock.
- Recommended: no frame threading (see the [epic](/quest/m2/kodecs-h264/README.md)).
  Slice threading only if real live streams carry multiple slices, which
  low-latency encoders often do.

## Hosts

- linux - x86_64 kernels (AVX2)
