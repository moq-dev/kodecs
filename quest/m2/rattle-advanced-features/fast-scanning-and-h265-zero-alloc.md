# [M] Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc

## Goal

Eliminate scalar byte-by-byte / bit-by-bit scanning bottlenecks across
`rattle/rbsp`, `rattle/kodecs_h265`, `kodecs-mpegts`, `kodecs-rtsp`,
`kodecs-mp4`, `kodecs-rtmp`, `kodecs-flv`, and `rattle/kodecs_yuv` using
Rattle's verified SIMD/SWAR/bit primitives (`carryless_mul`,
`core::slice::words::find_byte`, `slice::are_bytes`, `Simd::load_or`,
`bit_extract`, `trailing_zeros`/`leading_zeros`), and add a zero-alloc
streaming EBSP reader in `rbsp` so `kodecs-h265` parses common slice headers
with zero heap allocations (per `VISION.md`).

Non-goals: porting the remaining unported Rust engines of `kodecs-mpegts`
(`write.rs`, `schedule.rs`, etc.); replacing `kodecs_yuv/src/color.rt`'s
`swizzle_dyn` sentinel-255 pattern; or changing public wire/API signatures.

## Plan

All primitives below are verified available on pinned `snek-v0.2.0` + Rattle
`3237c1496b` (`mir2rs-rt/src/rt.rs` already lowers `carryless_mul` /
`widening_carryless_mul` to x86 `PCLMULQDQ` & ARM64 `PMULL`, and
`bit_extract` to x86 BMI2 `_pext_u64` with scalar fallbacks):

1. **Hardware-accelerated / table-verified MPEG-2 CRC-32 (`kodecs-mpegts/src/psi.rt:27-38`)**:
   - Replace the naive nested byte × 8-bit loop in `psi.rt::crc32` with a
     faster verified implementation: benchmark `carryless_mul` /
     `widening_carryless_mul` folding (hardware `PCLMULQDQ`/`PMULL`) vs a
     256-entry lookup table on native x86-64, ARM64, and `wasm32`, keeping the
     fastest option (or hybrid) and **proving it bit-exact against the
     bit-by-bit MPEG-2 CRC-32 specification** (using `native.Bool.eq_of_all_below`
     for any 256-entry table).
2. **`rattle/rbsp` SIMD/bit modernization + zero-alloc streaming EBSP reader**:
   - `src/escape.rt:4-46`: accelerate `unescape` and `escape` using
     `core::slice::words::find_byte` (matching the 16-byte/32-byte zero-skip
     speed of `kodecs-h264/src/syntax/bits.rs:484-530` without `external_body`).
   - `src/start_code.rt:10-43`: benchmark 1-load-per-32B / `find_byte` +
     `Simd::load_or` tail vs the current 3 overlapping 32-byte loads + scalar
     `rest` loop, keeping only a measured speedup on native + `wasm32` while
     preserving the exact `IsFirstCode` proof in `proofs/Codes.antt`.
   - `src/bits.rt:89-356`: replace manual `last_bit` loop (L328-335) with
     `trailing_zeros`, `ceil_log2` loop (L346-356) with `leading_zeros`,
     `last_word` (L304-312) with `Simd::load_or` (if faster), and simplify
     `(ahead / 2 >> (63 - count))` / `peek16_at_end` with `bit_extract` where
     it simplifies `proofs/Lib.antt` without regressing speed.
   - **Single owner of `rattle/rbsp`'s zero-alloc streaming EBSP reader**:
     graduate the streaming EBSP `BitReader` design from
     [kixel-ai/snek#290](https://github.com/kixel-ai/snek/issues/290) into
     `rattle/rbsp` (skipping `00 00 03` emulation prevention bytes on the fly
     without allocating an unescaped `Vec<u8>`), so `kodecs-h265` and
     `kodecs-h264` share one proven implementation without duplicate work in
     [syntax-and-transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
     (if `syntax-and-transforms.md` lands first without the streaming reader,
     migrate H.264 slice-header parsing onto `rbsp`'s streaming reader here as
     well so neither codec regresses zero-alloc header parsing).
3. **Zero-alloc H.265 slice-header parsing (`rattle/kodecs_h265`)**:
   - Migrate `parser.rt:73` (`slice_pps_id`) and `parser.rt:86,102`
     (`parse_slice`) off `rbsp::escape::unescape` (which currently allocates
     **two `Vec<u8>`s per slice header**) onto `rbsp`'s streaming EBSP reader.
   - Replace `slice.rt:213` `Order::read`'s internal `Vec<u32>` (bounded at
     `<= 15` entries) with a fixed `[u32; 15]` + `u8` length (allocating the
     public `RefPicListModification::{list_entry_l0, list_entry_l1}: Vec<u32>`
     fields at `slice.rt:549,553` only when the stream actually signals list
     modification, keeping the public `SliceHeader` API non-breaking), and
     remove gratuitous `.clone()`s in `sps.rt:751-764`, `vui.rt:205`, and
     `slice.rt:556` (`SliceHeader::inherit`).
   - Add `rattle/kodecs_h265/specs/Allows.antt` certifying genuinely
     non-allocating functions (`au_boundary`, `Nalu::new`, `Units::next`,
     `PocTracker::*`, `slice_pps_id`, and `rbsp`'s streaming reader) as
     `no_more`, while keeping `parse_slice` under `fallible_allocations` /
     `allocations` (since `Allows.antt` certifies functions, not inputs, and
     `parse_slice` still fills public `Vec<u32>` fields for RPLM and WPP/tile
     entry points). Add a `GlobalAlloc` allocation-count test proving common
     H.265 slice headers (no RPLM, no entry points) perform zero heap
     allocations at runtime.
4. **SWAR/SIMD byte scanning across container, protocol, and pixel cores**:
   - `kodecs-rtsp/src/session.rt:353-413` (`Driver::receive`): replace
     byte-by-byte header/body pushing with bulk `extend_from_slice` for
     `Content-Length` bodies + `words::find_byte` (`b'$'`, `b'\r'`) +
     `slice::are_bytes` (`b"\r\n\r\n"`); accelerate `video.rt:60-67`
     (`start_code`) with `words::find_byte` + `are_bytes`.
   - `kodecs-mpegts/src/packet.rt:60-66` (`frame` `0x47` sync scan): use
     `words::find_byte`; move `kodecs-mpegts/src/video.rs:17-21`'s
     `memchr::memmem::find` Annex-B scan into `video.rt` (or `rbsp::start_code::find`).
   - `kodecs-mp4/src/text.rt:21-114` (7 NUL-byte loops) and `metadata.rt:130-135`:
     use `words::find_byte(s, 0).is_some()`.
   - `kodecs-rtmp/src/client.rt:23-31` (`contains`) -> `words::find_byte` +
     `are_bytes` (deleting `client-contains` in `proofs/Invariants.antt:144`);
     `kodecs-flv/src/file.rt:28` -> `slice::are_bytes(&data[..3], b"FLV")`.
   - `rattle/kodecs_yuv/src/scale.rt:106-115` (`load_some`): replace stack
     `[0u8; 32]` + `copy_from_slice` tail load with `Simd::load_or`.
5. **Verification**:
   - Prove all edited crates on Linux (`just rattle-prove`), commit refreshed
     `mir/` records, run `nix develop --command just ci`, `just rattle-package`,
     `kodecs-rbsp-harness`, `kodecs-h264-reference` (H.265 differential checks),
     `kodecs-mpegts` / `kodecs-rtsp` / `kodecs-mp4` / `kodecs-rtmp` / `kodecs-flv`
     fuzz & model suites, and include before/after microbenchmark numbers for
     CRC-32, RBSP, and RTSP `Driver::receive` in PR `## Validation`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, benchmarks, and `just rattle-package`.

## Related

- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - shared `Allows.antt` `no_more` certification
- [syntax-and-transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - H.264 syntax port can reuse `rbsp`'s streaming EBSP reader
- [kodecs-rtsp anti-misuse API](/quest/m2/anti-misuse-apis/kodecs-rtsp.md) - coordinate edits to `kodecs-rtsp`
