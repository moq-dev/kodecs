# [M] Shatter the kodecs-h264 encoder 8-thread Amdahl scaling wall and register missing AVX2 roots

## Goal

Fix the architectural multi-core bottleneck in `kodecs-h264`'s encoder that
currently caps 8-thread 1080p speedup at **3.0×–3.65×** (`16.8 ms -> 4.6 ms` on
1080p3000k Baseline, `43.6 ms -> 14.5 ms` on 1080p6000k Main IDR, and only
`1.17×` at 2 threads in `BENCHMARKS.md`) by replacing per-frame OS thread
spawning, per-frame cell allocations, and the global `Mutex<Turn>` that
serializes CABAC, deblocking, and 3.1 MB of plane copies on one thread —
pushing 8-thread 1080p scaling toward its Amdahl ceiling (`≥6×`) while keeping
`#![forbid(unsafe_code)]` (`kodecs-h264/src/encode/mod.rs:2`) strictly intact
and preserving bit-identical Annex B output across 1, 2, 4, and 8 threads —
plus eliminating `encode/halves.rs` per-band heap allocations, adding missing
hot transform/SATD/quant `avx2-roots`, and vectorizing High profile scalar SSD.

Non-goals: lifting `#![forbid(unsafe_code)]` on `kodecs-h264/src/encode/`;
duplicating `#938`/`#939`'s per-frame `Vec<Step>`/`residual`/AQ fixes or
`just compression` multi-ref sweep (owned by
[h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md));
porting `encode/rows.rs` into Rattle before `mir2rs` supports `std::thread`
(owned by
[kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md),
which requires this quest and will inherit its pooled design); or breaking
bit-identical output across thread counts.

## Plan

1. **Compute the Amdahl ceiling before editing**:
   - Measure 1T/2T/4T/8T time breakdown on `camera-1080p/{3000k,6000k}`
     (Baseline, Main, High; P-frames and IDRs): isolate thread spawn/join,
     row analysis/ME/reconstruct, CABAC `slice.append`, MB store, 3.1 MB
     `copy_from_slice`, and `deblock::row`.
   - Record the irreducible serial fraction (CABAC arithmetic coding only) and
     resulting 8-thread Amdahl ceiling in PR `## Validation`.
2. **Replace per-frame thread spawn & per-frame cell allocations under `#![forbid(unsafe_code)]` (`encode/rows.rs:10-190`)**:
   - Keep `#![forbid(unsafe_code)]` strictly intact across `kodecs-h264/src/encode/`.
   - Hold a persistent reusable worker pool inside `Encoder` (lazily started
     when `threads > 1`, cleanly shut down on `Drop`, compiling out cleanly on
     `wasm32`) so `encode()` and RC retries pay zero OS thread spawn/join cost
     (saving ~150–500 µs/frame). Because persistent threads cannot borrow a
     caller's `&[u8]` stack frame directly in safe Rust, hand workers owned /
     `Arc`-wrapped reusable frame storage (e.g. copying the caller's input into
     `Encoder`'s pre-allocated `Arc<Source>` or reusing pooled buffers once per
     frame, or verifying whether scoped-pool dispatch with reusable `Arc`
     references + `OnceLock::take()` cell reuse is strictly cheaper than
     per-frame `std::thread::scope` spawns — measure both!).
   - Reuse the row-wavefront cell grid across frames (e.g. `OnceLock::take()`
     on a pre-allocated `Vec<OnceLock<Option<Coded>>>` or per-row locked
     buffers reused between frames) instead of allocating and dropping 8,160
     cells on every frame attempt.
3. **Decouple deblocking, plane copies, and worker stalls from the global `Mutex<Turn>` (`encode/mod.rs:895-962`, `rows.rs:157-170`)**:
   - Today every worker finishes a row and blocks inside `next.wait_while(turn,
     |t| t.y != y)` with `notify_all()` thundering herds while ONE thread
     serially runs `slice.append` (CABAC), `coded.store`, full 3-plane 3.1 MB
     `copy_from_slice`, AND `deblock::row`!
   - Eliminate the stall in safe Rust: give each row a pre-allocated result
     slot (owned `RowBits`/`RowBins` + row pixel buffer swapped into the slot
     under a tiny O(1) lock) so workers immediately grab a fresh scratch buffer
     and claim the next ready row without waiting for `turn.y`, while a
     dedicated ordered drain (or whichever thread finishes the next expected
     row) runs CABAC `slice.append` and returns recycled row buffers.
   - Move `deblock::row` off the serial CABAC critical path: hand finished row
     slices (via safe `split_at_mut` / per-row buffer ownership once row
     `y + 1` no longer reads row `y`'s unfiltered bottom edge) to parallel
     deblocking or a pipelined deblock stage overlapping with CABAC, so only
     ordered CABAC entropy coding remains serial.
   - Preserve exact early-stop (`Stop::Overflow` / `Stop::Over`) semantics and
     100% bit-identical stream hashes across 1, 2, 4, and 8 threads.
4. **Eliminate remaining hot-path allocs & missing SIMD roots**:
   - Reuse the `sums` scratch buffer in `kodecs-h264/src/encode/halves.rs:212`
     instead of `vec![0; 6 * stride]` (~12 KB/band × ~18 bands/ref/frame).
   - Add missing hot transform/SATD/quant functions to
     `kodecs-h264/snek.toml` `avx2-roots` (`transform::{satd4x4,satd16x4,
     satd16x16,forward4x4,forward16x4,quant4x4,quant16x4,quant16x4_round}`,
     `encode_transform8::{forward8x8,quant8x8}`), measuring both speed and
     binary size against `scripts/size-budgets.json`.
   - Vectorize scalar SSD `error()` in `kodecs-h264/src/encode/macroblock/high.rs:84-99`
     and measure `sads16x8` vs hardware `psadbw` (noting dependency on
     [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) for
     `sum_abs_diff` if `mir2rs` still emits widened ops).
5. **Verification**:
   - Run `just rattle-prove` on Linux if `.rt`/`snek.toml` changed.
   - Verify `#![forbid(unsafe_code)]` remains untouched, bit-identical Annex B
     stream hashes hold across 1, 2, 4, and 8 threads for every profile and
     source, and rapid `Encoder` creation/drop + RC retry stress tests pass.
   - Record ≥5 alternating gated A/B trials via `just bench origin/main`
     across 1/2/4/8 threads (Baseline, Main, High; P-frame & IDR ms + scaling
     ratio vs computed Amdahl ceiling) and `scripts/bench-size.sh` deltas in PR
     `## Validation`.
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, multi-core `just bench origin/main`, `just reference`, `just ci`, and `just rattle-package kodecs-h264`.
- x86_64 - measure 1/2/4/8-thread scaling and AVX2 roots against `BENCHMARKS.md`.

## Related

- [h264-encoder-hotpath-and-benchmarks](/quest/m2/h264-encoder-hotpath-and-benchmarks.md) - `#938`/`#939` per-frame alloc fixes, multi-ref SATD/CABAC pricing, and compression sweep
- [kodecs-h264-encoder-rows-threads](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-rows-threads.md) - later Rattle port that inherits this safe pooled architecture
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` hardware lowering for `sum_abs_diff` (`psadbw`) and `noalias`/`inbounds`
