# [M] Parse H.264 slice headers zero-alloc via streaming EBSP reader and drop VA-API double-framing

## Goal

`kodecs-h264::Parser::parse_unit` reads slice headers directly from raw EBSP
bytes with zero heap allocation and O(header) work, and `kodecs-vaapi` frames
and parses each H.264 NAL unit once without double-framing—making keyframe
slice-header parsing orders of magnitude faster for hardware decoders and
downstream `moq-mux` TS ingest with zero public API break.

Non-goals: rewriting hand-written `kodecs-h265` ahead of its Rattle graduation
([#539](https://github.com/moq-dev/kodecs/issues/539))—H.265/RBSP streaming is
tracked upstream in [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Validate header-only via a streaming EBSP reader in `kodecs-h264::Parser`
  (matching `kodecs-h265` and `kodecs-h264::Decoder`, which validate slice data
  during decode) rather than keeping full-NAL body emulation validation in
  `Parser` (rejected: zero-alloc full-NAL SWAR validation, which stays
  O(payload); superseded below from handwritten Verus `bits.rs` to Rattle
  `rbsp`/`kodecs-h264`).
- ✅ Leave `kodecs-h265` untouched ahead of
  [#539](https://github.com/moq-dev/kodecs/issues/539) and file the RBSP
  streaming change in [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290)
  (rejected: duplicating work in hand-written `kodecs-h265`).

Decided 2026-12-25 (maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Move from `m1` to `m2` and block behind
  [kodecs-h264's native Rattle port](/quest/m2/rattle-port/kodecs-h264.md) so
  streaming EBSP slice-header parsing lands once in Rattle's shared `rbsp` /
  `kodecs-h264` modules (aligning with
  [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290)) rather
  than building a second handwritten Verus streaming reader in Rust
  `kodecs-h264/src/syntax/bits.rs`.

Root causes:

- `kodecs-h264/src/syntax/parser.rs:189` calls `unescape(nal.payload, self.max_bytes)?`
  on every `Slice | SliceIdr | SliceDpa` NAL (100 KB–2 MB on 1080p/4K IDRs),
  which heap-allocates `Vec::with_capacity(ebsp.len())` (crossing glibc's 128 KB
  `M_MMAP_THRESHOLD` → `mmap` + minor faults + `munmap`) and executes a scalar
  byte-by-byte `out.push(byte)` loop over the whole slice payload just to read a
  ~15–30 B header before dropping the `Vec`. Lines `184` and `207` also unescape
  and discard entire `Other`/unsupported NAL payloads.
- `kodecs-vaapi/src/decode.rs:634, 655` frames each NAL with `next_nalu` and
  then re-frames the same bytes inside `self.parser.next`. (Keep the
  `access_unit.windows(3).any(|w| w == [0, 0, 1])` guard at `:525`—it
  short-circuits on valid Annex-B input and rejects length-prefixed AVCC input,
  tested by `an_access_unit_without_a_start_code_is_an_error`.)

Work:

1. In the graduated Rattle `rbsp` / `kodecs-h264` parser (if not already landed
   upstream via [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290)),
   add a proven `#![total]` / `#![never_panics]` zero-allocation streaming EBSP
   bit reader that strips `00 00 03` emulation-prevention bytes on the fly
   (rejecting illegal `00 00 00/01/02` and `00 00 03 [>3]` sequences encountered
   within the header) inside a fast refill loop, touching only the bytes
   consumed by `SliceHeader::pps_id` / `SliceHeader::parse`.
2. Switch `Parser::parse_unit` to use the streaming EBSP reader for
   `Slice | SliceIdr | SliceDpa` and skip dead full-payload `unescape()` on
   `Other` and unsupported partition NALs (keeping byte-budget checks intact).
   Update any parser unit tests that assumed `Parser` rejected corrupt emulation
   bytes past the slice header, documenting the header-only contract alongside
   `kodecs-h265`.
3. In `kodecs-vaapi/src/decode.rs`, eliminate the `next_nalu` + `self.parser.next`
   double-framing (`:634, 655`) by framing each NAL once and feeding it directly
   to `Parser::parse_unit` (or `self.parser.next` alone), while keeping the
   no-start-code error guard (`:525`) intact.
4. Prove `.rt` edits via `snek`, keep `nix develop --command just ci` green,
   and add a benchmark measuring 1080p/4K IDR slice-header parsing before and
   after.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle](/quest/m2/rattle-port/kodecs-h264.md) - graduates `kodecs-h264` syntax onto shared Rattle `rbsp` first so streaming EBSP lands once in Rattle (aligned with [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290))

## Related

- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - replaces `Parser::new(usize::MAX)` at `kodecs-vaapi/src/decode.rs:633`; preserve that Level 6.2 budget when removing double-framing at `:634,655`
- [Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) - also edits `kodecs-vaapi/src/decode.rs`
- [Drop tracing-attributes and remove thiserror from single-error crates](/quest/m2/dep-trim/proc-macros-and-thiserror.md) - also edits `kodecs-h264/src/syntax/bits.rs`
- [kixel-ai/rattle2#290](https://github.com/kixel-ai/rattle2/issues/290) - matching streaming EBSP reader in `rattle/rbsp` for `kodecs-h265`
- [#539](https://github.com/moq-dev/kodecs/issues/539) - Rattle graduation of `kodecs-h265` and `rbsp`
- [VA-API async ring & pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - touches the same `kodecs-vaapi` decode path
