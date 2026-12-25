# [L] Replace per-frame H.264 encoder thread spawns and serial Mutex deblock with a persistent lock-free wavefront pool

## Goal

`kodecs-h264` software encoding scales cleanly across 16–32+ cores on 1080p and
4K frames without regressing at high thread counts or changing the encoded bytes
across thread counts, while keeping `threads == 1` thread-free and using no
global thread pool.

Non-goals: multi-slice-per-thread encoding (already rejected in
[#483](https://github.com/moq-dev/kodecs/pull/483)), frame threading, or public
`Encoder` API changes.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Replace per-frame thread spawns, `OnceLock` grids, and serial `Mutex`
  deblocking/copying with a persistent `Encoder`-owned lock-free wavefront pool
  while keeping 1..N thread byte-identity (rejected: multi-slice-per-thread;
  leaving the 16T/32T scaling wall unfixed).

Measured baseline on 64-core Neoverse-V3 (`just compression speed camera-1080p 1,2,4,8,16,32`):

- `camera-1080p/3000k`: 1T 24.8 ms → 8T 4.4 ms → 16T 3.5 ms (7.1×) → **32T 4.2 ms (+20% regression; IDR 4.5 → 5.7 ms, +27%)**.
- `camera-1080p/6000k`: 1T 30.0 ms → 16T 3.7 ms → **32T 4.4 ms (+19% regression)**.

Root causes in `kodecs-h264/src/encode/rows.rs` and `kodecs-h264/src/encode/mod.rs`:

1. `rows::run` allocates a fresh `Vec<OnceLock<Option<T>>>` of `width_mbs * height_mbs`
   cells (8,160 for 1080p, 32,400 for 4K) and spawns/joins `threads - 1` OS
   threads via `std::thread::Builder::new().spawn_scoped` on **every** pass
   (`complexity()`, `picture()`, and every rate-control retry = 62+ thread
   spawns/frame at 32T).
2. Every macroblock waits on `OnceLock::wait()`, and every row funnels through a
   single `Mutex<Turn>` + `Condvar::notify_all()` critical section that serially
   runs `worker.bits.append`, a 3.1 MB row memcpy (`worker.planes -> self.pic.planes`),
   and all of `deblock::row` on one thread.

Design (100% safe Rust — keeping `AGENTS.md`'s rule that `unsafe` lives only in
SIMD/assembly kernel wrappers):

- Own a persistent worker pool inside `Encoder` (spawning `threads - 1` `'static`
  workers once at `Encoder::new` when `threads > 1`, `0` threads when
  `threads == 1`, joining cleanly on `Drop`, with no global pool). Share
  immutable frame inputs (`src`, `reference`, slice/quant parameters) via
  `Arc`-wrapped state that `Encoder` reclaims with `Arc::get_mut` once workers
  park at the frame barrier—avoiding lifetime erasure or `unsafe` borrows.
- Allocate the wavefront grid (`Arc<Vec<OnceLock<Option<Coded>>>>`, or coarse
  chunks of 4–8 MBs per cell to shrink synchronization count 4–8×) **once** on
  `Encoder` instead of per pass, resetting cells in place with `OnceLock::take`
  via `Arc::get_mut` between passes (zero per-frame heap allocation, zero
  `unsafe`).
- Decouple reconstruction workers from the serial `Mutex<Turn>` bottleneck so
  workers never stall on `deblock::row`, plane copies, or `RowBits::append`:
  store reconstructed rows in owned per-row bands (swapped/sent without copying
  3.1 MB across threads), and either run `deblock::row` in parallel across
  disjoint owned row bands (passing each completed row's bottom 4-line overlap
  to the row below) or pipeline `deblock::row` + `RowBits::append` on a
  dedicated ordered commit worker while all reconstruction workers proceed
  unblocked. Benchmark both safe designs on 16–32 cores and keep the faster one.
- Verify output is **byte-identical** across 1, 2, 4, 8, 16, and 32 threads on
  existing property, fuzz, and reference clips (matching the current stream
  hashes on `main`), check thread handoff with ThreadSanitizer (or a `klaw`
  model), and report before/after `just compression speed camera-1080p 1,2,4,8,16,32`.

## Related

- [Cache half-pel planes, reuse complexity ME, and 64-bit BitWriter](/quest/m1/kodecs-h264-encoder/halfpel-and-bitstream.md) - orthogonal single-thread encoder speedup in the same epic
