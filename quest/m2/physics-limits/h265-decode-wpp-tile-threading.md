# [M] Add deterministic WPP and Tile multi-threaded decoding to kodecs-h265

## Goal

Exploit HEVC's native Wavefront Parallel Processing (WPP) and Tile parallelism
in `kodecs-h265`'s native Rattle decoder core (once
[kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md)
moves `decode/decoder.rs` into `.rt` and `mir2rs` supports `std::thread` via
[kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933)) using a
persistent safe worker pool so multi-core 1080p/4K HEVC decode scales toward
hardware core count (and runs post-picture deblocking + SAO in parallel across
CTU rows/tiles) while keeping `#![forbid(unsafe_code)]` (`kodecs-h265/src/lib.rs:53`)
and 100% bit-exact 136/136 ITU-T H.265.1 MD5 parity across 1, 2, 4, and 8
threads and compiling cleanly on `wasm32`.

Non-goals: lifting `#![forbid(unsafe_code)]` or pulling `decode/decoder.rs`
back out of `.rt` into Rust; frame-level speculative reordering that adds
output latency on live streams; spawning OS threads per picture; or duplicating
single-thread SIMD kernel work (owned by
[h265-decode-simd-kernels](/quest/m2/physics-limits/h265-decode-simd-kernels.md)).

## Plan

1. **Expose thread configuration and a safe persistent worker pool in `kodecs-h265`**:
   - Keep `#![forbid(unsafe_code)]` and zero `unsafe` in `.rt` strictly intact.
   - Add clean thread-count configuration on `Decoder` (defaulting to single-
     threaded, compiling out cleanly on `wasm32`, zero compat shims).
   - Maintain a persistent reusable worker pool inside `Decoder` (no per-frame
     thread spawn/join overhead) using safe disjoint slice/buffer ownership
     (`split_at_mut` / per-tile or per-row synchronized slots, no raw aliasing
     pointers) with clean shutdown on `Drop` and OOM-atomic rollback.
2. **Parallelize HEVC Tiles and WPP CTU rows deterministically**:
   - **Tiles**: decode independent tiles in parallel using PPS tile boundaries
     and slice entry-point offsets (`entry_point_offset_minus1`), writing into
     disjoint tile slices with zero inter-tile synchronization during slice
     decode.
   - **WPP**: when `entropy_coding_sync_enabled_flag` is set, launch CTU rows
     in wavefront order using slice entry-point offsets and safe per-row
     wavefront synchronization: row `y` waits for zero-based CTU `(1, y - 1)`
     (`place.column == 1` in `kodecs-h265/src/decode/slice.rt:309`, where WPP
     CABAC contexts are saved — or for the end of row `y - 1` when the picture
     is 1 CTU wide) and stays ≥2 CTUs behind row `y - 1` for spatial/MVP
     prediction.
   - **Parallel loop filtering (deblock + SAO)**: run deblocking and SAO in
     parallel across disjoint CTU rows/tiles respecting HEVC filter boundary
     dependencies (`loop_filter_across_tiles_enabled_flag` and vertical/
     horizontal pass ordering).
3. **Verification & scaling measurements**:
   - Verify 100% bit-exact MD5 parity across 1, 2, 4, and 8 threads on all
     136/136 ITU-T H.265.1 conformance streams (specifically exercising WPP
     and Tile conformance streams like `WPP_A_ericsson_MAIN_2`, 1-CTU-wide and
     2-CTU-wide edge cases, and `TILES_*`).
   - Record ≥5 alternating gated A/B trials measuring 1T/2T/4T/8T decode
     throughput and core scaling efficiency against Amdahl limits on WPP/Tile
     streams and 1080p/4K captures.
   - Run `just rattle-prove`, `nix develop --command just ci`,
     `just reference`, and `just rattle-package kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, multi-core `h265_decode` benchmarks, `just reference` (136/136 MD5), `just ci`, and `just rattle-package kodecs-h265`.

## Required

- [kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md) - moves `decode/decoder.rs` into `.rt` before adding native Rattle WPP/Tile threading

## Waiting

- kixel-ai/snek: [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933) (`mir2rs` support for `std::thread` / lifting `intrinsic spawn` refusal) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 933 -R kixel-ai/snek --json state` and `snek.toml`

## Related

- [h265-decode-simd-kernels](/quest/m2/physics-limits/h265-decode-simd-kernels.md) - single-threaded IDCT/deblock/MC SIMD speedup
- [h265-graduate-decode-api](/quest/m2/h265-graduate-decode-api.md) - stabilizes the public `decode` API
