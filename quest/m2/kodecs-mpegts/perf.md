# [L] Eliminate per-packet allocations, u128 divisions, and copies in kodecs-mpegts

## Goal

Remove per-packet software 128-bit divisions, per-slot/per-packet heap
allocations, and triple packet copies in `Schedule::padded`/`Slot::layout`, and
remove per-PUSI allocations and redundant copies in `Headers`/`Demux`/`Continuity`
so CBR muxing and demuxing scale 5–10× at high bitrates—changing `Slot::layout`
to write into a caller-supplied `&mut Vec<u8>` while keeping wire output and
ISO 13818-1 / TR 101 290 semantics exact.

Non-goals: duplicating the Annex-B scanner and module consolidation in
[consolidate](/quest/m2/kodecs-mpegts/consolidate.md) or removing audio PES
re-packing (`Pack`).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Change `Slot::layout` directly to write into a caller-provided `&mut Vec<u8>`
  (breaking `0.x` release cleanly before `moq-mux` adopts `kodecs-mpegts`) to
  eliminate the final per-slot output allocation and copy (rejected: keeping
  `Slot::layout` returning a fresh `Vec<u8>`).
- ✅ Keep exact 188-byte ISO 13818-1 duplicate detection in `Continuity` rather
  than approximating with a hash, optimizing layout and guarding `is_duplicate`
  with `cc == last_cc` first.

Measured baseline on Neoverse-V3 (`swole bench -p kodecs-mpegts`):

- Export: `export[padded]` = **1.537 ms** (2 s @ 12 Mbps ≈ 96 ns/pkt) vs `export[unpadded]` = **704.5 µs** (**2.18× slower**).
- Import: `demux[loops_4]` = **32.59 µs** → `follow[loops_4]` = **74.52 µs** (**2.29×**) → `import[loops_4]` = **81.64 µs** (**2.50×**).

Work:

1. **CBR padded scheduler (`kodecs-mpegts/src/schedule.rs`)**:
   - Keep reusable scratch buffers on `Schedule` (`positions`, `holding`,
     `heads`, `occupancy`, `removals`, `ready`, `waiting`, `passed`) indexed by
     dense `lane_id: usize` instead of allocating ~8 fresh collections per 25 ms
     slot, allocating `let mut passed = Vec::new()` inside the per-packet loop
     (`:2858`), and doing repeated `FxHashMap<Pid, _>` lookups per packet.
   - Replace per-packet 128-bit software divisions (`__udivti3` via
     `#[inline(never)] pace.time()` at `:307-313`, working around LLVM #532)
     with exact incremental Bresenham/numerator accumulation across packet
     positions (0 divisions per packet, bit-exact timestamps).
   - Change `Slot::layout` (`:1210`) to append directly into a caller-supplied
     `out: &mut Vec<u8>` and emit directly from `Queued.packets` (reducing 3×
     188 B packet copies `pes_packets → Unit → Slot → layout` to 1).
2. **Demuxer & step detection (`kodecs-mpegts/src/step.rs`, `demux.rs`, `health.rs`)**:
   - In `Headers::read` (`step.rs:297`), parse single-packet PES headers
     directly from `&[u8]` (zero allocation for the 99.9%+ common case), only
     copying into a compact inline `[u8; 265]` buffer when a PES header spans
     TS packets.
   - In `Demux` (`demux.rs:156, 329-335`), route aligned 188 B runs directly from
     incoming slices without copying into `scratch` + `memmove` on `drain()`
     whenever `scratch` is empty.
   - In `Continuity` (`health.rs:677-683, 745-748, 785`), guard `is_duplicate`
     with `cc == last_cc` first and store `last_pkt: [u8; 188]` out-of-line
     (e.g. dense slab / separate table) so the hot per-PID entry stays compact
     in L1 cache while preserving exact ISO 13818-1 byte equality.
3. Verify byte-identical TS mux output and identical demux/TR 101 290 verdicts
   against existing captures, `proptest` state-machine models, and fuzz targets,
   and report before/after `swole bench -p kodecs-mpegts`.

## Related

- [Consolidate kodecs-mpegts Annex-B and modules](/quest/m2/kodecs-mpegts/consolidate.md) - complementary module cleanup under the same epic
