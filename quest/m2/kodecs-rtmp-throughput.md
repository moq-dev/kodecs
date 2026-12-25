# [L] Rewrite kodecs-rtmp chunk deserializer and replace Io::outgoing with zero-copy vectored TX

## Goal

Eliminate the measured 9–13× chunked RTMP receive slowdown in `ChunkDeserializer`
and replace `Io::outgoing() -> &[u8]` with vectored/chunked TX slices so 1-to-N
RTMP fanout sends shared `Bytes` payloads without copying them into each peer's
buffer—preserving RTMP wire conformance, cancel-safe partial writes, and
bounded-memory guarantees.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Rewrite `ChunkDeserializer` internally AND replace `Io::outgoing() -> &[u8]`
  with vectored/chunked TX slices for zero-copy 1-to-N fanout, accepting a
  breaking `kodecs-rtmp` release with downstream adoption tracked in
  [moq-dev/moq#13808](https://github.com/moq-dev/moq/issues/13808) (rejected:
  internal deserializer rewrite only).

Decided 2026-12-25 (maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Block behind [kodecs-rtmp's native Rattle port](/quest/m2/rattle-port/kodecs-rtmp.md)
  so the direct-indexed `ChunkDeserializer` rewrite and zero-copy vectored TX
  shell land directly on the graduated native Rattle crate rather than
  rewriting handwritten Rust right before porting it.

Measured baseline on Neoverse-V3 (`swole bench -p kodecs-rtmp`):

- `rtmp_chunks[ids_1/chunk_128/65536]`: **48.89 µs** (1.34 GB/s) vs `chunk_4096/65536` **3.683 µs** (**13.3× slower**); `chunk_128/4096`: **3.530 µs** vs `chunk_4096/4096` **322.3 ns** (**11.0× slower**).
- `rtmp_client_receive[262144]`: **29.52 µs** vs `rtmp_client_send[262144]` **3.211 µs** (**9.2× slower**; jumps **28.9×** from 16 KB `1.023 µs` to 256 KB as `assembly.data` crosses glibc's 128 KB `M_MMAP_THRESHOLD`).

Root causes:

1. `kodecs-rtmp/src/chunk_io/deserializer.rs:25-30, 224-251, 355-417`: uses two
   SipHash `HashMap<u32, _>`s (`previous_headers`, `assemblies`) despite
   `MAX_CHUNK_STREAMS = 256` and real streams using CSIDs 2–6; executes 4–5
   hash operations + 6 `ParseStage` enum loop steps per chunk.
2. Line `245` calls `let _ = self.buffer.split_to(next_index)` instead of
   `.advance(next_index)`, permanently promoting `BytesMut` to heap `KIND_ARC`
   with an atomic refcount inc+dec on every chunk header.
3. Multi-chunk frames copy twice and reallocate geometrically (`0 → 4K → … → 256K`
   in `assembly.data: Vec<u8>`), triggering `mmap` + minor page faults + `munmap`
   on every ≥128 KB keyframe.
4. `kodecs-rtmp/src/io.rs:230` (`ChunkSerializer::serialize_into`) copies the
   full video `Bytes` payload into `self.outgoing: BytesMut` for every viewer.

Work (building on the graduated Rattle `kodecs-rtmp` crate — fast chunk
deserialization in proven `.rt` modules and vectored `Bytes`/`IoSlice` framing
in the thin Rust `Io` shell):

- **Deserializer**: Collapse `previous_headers` and `assemblies` into a single
  direct-indexed `[Option<CsidSlot>; 64]` fast table (with compact overflow map
  for CSID 64..65599 while enforcing `MAX_CHUNK_STREAMS = 256`). Replace
  `split_to` + per-field `ParseStage` ping-pong with a tight contiguous-chunk
  cursor loop over `&[u8]` (falling back to staged suspension only on partial
  headers). Back multi-chunk assemblies with a reusable/pooled `BytesMut` slab
  (keeping `MAX_ASSEMBLY_BYTES` accounting and never pre-allocating untrusted
  declared lengths ahead of received bytes) so steady-state keyframes avoid
  geometric reallocs and `mmap` faults.
- **Vectored TX API**: Replace `Io::outgoing(&self) -> &[u8]` with a vectored
  output view (e.g. `Io::outgoing_slices(&self, dst: &mut [IoSlice<'_>]) -> usize`
  or `Io::outgoing_chunks(&self) -> impl Iterator<Item = &[u8]>` + `Io::has_outgoing()`,
  keeping `Io::sent(&mut self, count: usize)`). Store queued outbound data as a
  ring of compact inline chunk headers (`SmallVec` / header slab) interleaved
  with shared `Bytes` payload slices so `send_video`/`send_audio` clones only
  the `Bytes` handle instead of copying frame bytes per viewer.
- Preserve `replies` backpressure semantics (`wants_read()` blocks until reply
  bytes are drained) and all `klaw` / fuzz / `assert_bounded` invariants.
- Verify with `snek` proofs, `just ci`, `klaw` models, and before/after
  `swole bench -p kodecs-rtmp`.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Port kodecs-rtmp wire layer and session state machines to native Rattle](/quest/m2/rattle-port/kodecs-rtmp.md) - graduates `rattle/kodecs_rtmp_wire` and ports `kodecs-rtmp` to native Rattle first so the fast chunk deserializer and vectored TX rewrite happen once in Rattle

## Related

- [moq-dev/moq#13808](https://github.com/moq-dev/moq/issues/13808) - downstream `moq-rtmp` adoption of vectored `kodecs-rtmp::Io` TX
