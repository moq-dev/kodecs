# [S] Fix MPEG-TS start-code SIMD regression, RBSP escaped finish_extension, and scanning benchmarks

## Goal

Restore SIMD Annex-B start-code scanning in `kodecs-mpegts` (regressed when PR
`#827` replaced `memchr::memmem` with a scalar `find_byte(0)` loop), guard
against the latent logical-vs-physical bug in `rattle/rbsp`'s
`BitReader::finish_extension` on escaped readers (and evaluate lazy
`BitReader::ebsp`), and run the missing before/after scanning and CRC-32
benchmarks (`carryless_mul` vs 256-entry table).

Non-goals: changing public Rust APIs or wire formats across `kodecs-mpegts`,
`kodecs-rtsp`, `kodecs-h265`, or `rattle/rbsp`.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` audit of `#827`):

- ✅ Plan one `[S]` `m2` follow-up quest fixing the `kodecs-mpegts` start-code
  SIMD regression (`rbsp::start_code::find`), guarding/fixing
  `rbsp::BitReader::finish_extension` on escaped readers (plus evaluating lazy
  `ebsp`), and running the missing CRC-32 (`carryless_mul` vs table) and
  scanning microbenchmarks (rejected: skipping CRC benchmarking; dropping the
  follow-up).

1. **Restore SIMD Annex-B start-code scanning in `kodecs-mpegts` (and audit `kodecs-rtsp`)**:
   - `kodecs-mpegts/src/video.rt:15-26` replaced `memchr::memmem::find(data,
     &[0, 0, 1])` with a loop calling `core::slice::words::find_byte(0, ...)`
     and stepping by 1 byte on every `0x00`—the single most common byte in
     H.264/H.265 video and zero-padded PES packets.
   - Add `rbsp` as a workspace Rattle dependency in `kodecs-mpegts/snek.toml`
     (reusing `rattle/rbsp`'s proven baseline SIMD `start_code::find`: 128-bit
     SSE2 on x86-64, NEON on ARM64, `simd128` on WASM), and preserve
     `kodecs-mpegts/src/video/test.rs`'s `annex_b_scan_keeps_extra_zero_padding`
     contract (returning the offset of the `00 00 01` suffix when extra leading
     zeros precede it).
   - Note: `rattle/rbsp/snek.toml:7-9` compiles AVX2 only for `rbsp`'s own
     exports, and `kodecs-mpegts/snek.toml` does not set `avx2 = true`. After
     benchmarking baseline 128-bit SIMD against the pre-`#827` `memchr`
     baseline on x86-64 AVX2, decide whether baseline SIMD suffices or whether
     enabling `avx2 = true` on `kodecs-mpegts` (after measuring its binary-size
     cost, or deferring to per-function AVX2 in `snek-v0.3.0`) is warranted.
   - Check `kodecs-rtsp/src/video.rt:64-75` (`start_code`), which has the same
     `find_byte(0)` loop: either switch it to `rbsp::start_code::find` or scan
     for `0x01` (verifying `data[at - 2..at] == [0, 0]`) if avoiding an `rbsp`
     dependency on `kodecs-rtsp` benchmarks comparably.
2. **Guard latent `rattle/rbsp/src/bits.rt` escaped `finish_extension` and evaluate lazy `ebsp`**:
   - `BitReader::finish_extension` (`rattle/rbsp/src/bits.rt:467-472`) compares
     logical `self.position` against physical `stop_bit(self.data)` when
     `self.escaped == true` (wrong whenever any `00 00 03` sequence exists, and
     can treat a trailing emulation-prevention `0x03` byte as the stop bit).
     This is currently **latent**: all existing callers (`vps.rt:135`,
     `sps.rt:631,893`, `pps.rt:560`) construct unescaped `BitReader::new`
     readers, while `BitReader::ebsp` is only used for slice headers.
   - Prefer a small, clean fix over disproportionate proof machinery until an
     escaped caller exists: either enforce `requires { !self.escaped }` on
     `BitReader::finish_extension` so escaped misuse fails to prove statically,
     or handle escaped stop-bit scanning cleanly if cheap to prove.
   - Evaluate replacing `BitReader::ebsp`'s eager full-slice byte-by-byte
     prescan (`rattle/rbsp/src/bits.rt:49-82`) with lazy on-demand streaming so
     callers (now including both `rattle/kodecs_h265/src/parser.rt` and
     `kodecs-h264/src/parser.rt:223-234`, which landed in PR `#766` with a
     4096-byte prefix cap) cannot accidentally trigger an O(NAL_size) scalar
     scan over a full coded slice. If proving lazy `ebsp` is disproportionate
     on pinned `snek-v0.2.0`, make the bounded-prefix requirement explicit in
     `BitReader::ebsp`'s contract/docs (matching `kodecs_h265` and
     `kodecs_h264`'s prefix caps) and record the proof tradeoff in PR
     `## Decisions`.
3. **Run missing before/after microbenchmarks (including `carryless_mul` CRC-32)**:
   - Measure before/after on x86-64 (and ARM64 / `wasm32` where available):
     - `kodecs-mpegts` Annex-B scanning (`find_byte(0)` vs `rbsp::start_code::find`
       vs pre-`#827` `memchr` baseline on zero-heavy and real video payloads);
     - `kodecs-mpegts/src/psi.rt` MPEG-2 CRC-32 (`carryless_mul` /
       `widening_carryless_mul` folding vs `#827`'s 256-entry `CRC32_TABLE`),
       keeping whichever proven implementation is faster (benchmark both short
       16–64 B PAT/PMT sections and 1–4 KiB tables);
     - `kodecs-rtsp/src/session.rt` `Driver::receive` throughput on coalesced
       interleaved + header streams.
   - Record all numbers in PR `## Validation`.
4. **Verification**:
   - Prove all edited Rattle crates on Linux (`just rattle-prove`), commit
     refreshed `mir/` records, and run `nix develop --command just ci`,
     `just rattle-package`, `kodecs-rbsp-harness`, `kodecs-h264-reference`
     (`h265_differential`), and `kodecs-mpegts` / `kodecs-rtsp` fuzz replays.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and microbenchmarks.

## Related

- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - keep `rbsp::bits` and `rbsp::start_code` certified `no_more`
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - per-function AVX2 if `kodecs-mpegts` needs 256-bit start-code search
