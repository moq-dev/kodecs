# [M] Push shared rattle/rbsp bitstream, start-code, escape, and CABAC kernels to hardware limits

## Goal

Optimize the shared `rattle/rbsp` core (used by `kodecs-h264`, `kodecs-h265`,
`kodecs-mpegts`, `kodecs-rtsp`, and `kodecs-aac`) toward its L2/ALU hardware
ceilings — replacing unbuffered per-call memory loads in `BitReader`, triple
overlapping 256-bit loads in `start_code::find`, 8-byte SWAR + mandatory
copy/byte-at-a-time pushes in `escape`/`unescape`, and unconditional `lzcnt` +
1-bit-at-a-time bypass loops in CABAC `Engine` — wire the needed AVX2 roots
into each `avx2 = "leaves"` downstream crate's `snek.toml` (such as
`kodecs-h264/snek.toml`), and add a dedicated `kodecs-rbsp-harness/benches/rbsp.rs`
swole benchmark reporting GB/s and cycles/bin.

Non-goals: relaxing any Agda/AnTT proof on `BitReader`, `Engine`, `start_code`,
or `escape`/`unescape`; introducing `unsafe` in `.rt`; changing
`rattle/rbsp/snek.toml` (which only builds `kodecs-rbsp-harness` exports, since
each dependent codec translates `rbsp` with its own `snek.toml`); or changing
H.264/H.265 bit-exact conformance.

## Plan

1. **Establish the baseline & hardware ceilings (`kodecs-rbsp-harness/benches/rbsp.rs`)**:
   - Add a `swole` benchmark in `kodecs-rbsp-harness/benches/rbsp.rs` covering:
     - `start_code::find` on realistic H.264/H.265 Annex B payloads (report
       GB/s vs L2/DRAM memcpy ceiling ~60–100 GB/s),
     - `escape` and `unescape` on zero-escape and dense-escape payloads (GB/s),
     - `BitReader` (`flag`, `bits`, `code`, `signed_code`, `peek16`) on
       CAVLC-like bitstreams (cycles/call), and
     - CABAC `Engine` (`decision` at ~85% MPS, `bypasses`, `exp_golomb`)
       (cycles/bin vs ~7–9 cyc/bin serial latency floor).
2. **Register-cache `BitReader` (`rattle/rbsp/src/bits.rt:177-240`)**:
   - Today `BitReader` stores only `position: u32` and performs an unaligned
     8-byte load + `u64::from_be_bytes` on every `ahead()`/`bits()`/`code()`
     call (and a byte-at-a-time 8-iteration loop in `escaped` mode), plus a
     byte load + div/mod on every `flag()`.
   - Add a 64-bit register bit-buffer (`cache: u64`, `left: u32`) refilled in
     bulk once per 32–56 bits so `flag()`, `peek16()`, `bits()`, and `code()`
     execute in ~1–2 cycles from registers while preserving exact `position()`,
     `read_bytes()`, `escaped` emulation-prevention skipping, and all
     `BitReader` AnTT postconditions.
3. **Vectorize `start_code::find` and `escape`/`unescape` to SIMD bandwidth (`rattle/rbsp/src/start_code.rt:13-21`, `escape.rt:7-74`)**:
   - Replace `start_code::find`'s 3 overlapping unaligned 32-byte loads per
     32-byte chunk (2 crossing 64B cache lines) with a single aligned/unaligned
     32-byte load per iteration scanning for `0x01` (or `0x00` with
     cross-chunk carry) to cut L1 load-port pressure by ~3×.
   - Replace `escape.rt`'s 8-byte SWAR `find_byte(0)` with `u8x32` SIMD zero
     scanning (4× wider on AVX2).
   - In `escape()`, avoid dropping to single-byte `out.try_push(0)` on every
     isolated `0x00` byte; bulk-copy runs up to actual `00 00 [00..=03]`
     boundaries.
   - Add a zero-copy fast path for `unescape()` (or borrowed-slice scan +
     fallback allocation) so slices with zero `00 00 03` bytes pay zero
     allocation and zero copy, and wire it into `kodecs-h264` / `kodecs-h265`
     NAL decoding where applicable.
4. **Tighten CABAC `Engine` critical path and wire downstream AVX2 roots (`rattle/rbsp/src/engine.rt:163-273`)**:
   - Profile `Engine::decision` disassembly on x86-64 and ARM64: test a fast
     MPS 1-bit renorm path (avoiding 3-cycle `lzcnt` on the ~80–90% MPS path)
     vs branchless `leading_zeros()` using `swole sim` + real CPU trials; keep
     only the strictly faster variant on both x86-64 and ARM64.
   - Batch `bypasses(count)` and `exp_golomb(k)` instead of calling `bypass()`
     one bit at a time with per-bit refill checks and per-bit `select`.
   - Because each dependent crate translates `rbsp` with its own `snek.toml`,
     add the relevant `rbsp` SIMD entry roots (e.g. `nal::split_annex_b`,
     `nal::unescape`, `nal::escape`, `decode_unescape::impl-Unescaper::push`)
     to `kodecs-h264/snek.toml` (and `kodecs-h265/snek.toml` once it uses
     `avx2 = "leaves"`) so shipped codecs actually dispatch AVX2 for the new
     `u8x32` scans without bloating non-SIMD parsers.
5. **Verification & downstream impact**:
   - Run `just rattle-prove` on Linux and commit refreshed `rattle/rbsp/mir/`
     and affected dependent `mir/` records.
   - Record ≥5 alternating gated A/B trials for `kodecs-rbsp-harness --bench
     rbsp`, plus downstream impact on `kodecs-h264-harness --bench decode`
     (CAVLC + CABAC) and `kodecs-h264-reference --bench h265_decode`.
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `swole sim`/`swole bench`, `just reference`, `just ci`, and `just rattle-package`.
- x86_64 - profile AVX2 `rbsp` throughput and H.264/H.265 decode downstream speedup.

## Required

- [split-h264-decode-bench-for-swole-sim](/quest/m1/split-h264-decode-bench-for-swole-sim.md) - provides `kodecs-h264-harness --bench decode` for deterministic downstream `swole sim` verification

## Related

- [h264-decode-past-ffmpeg](/quest/m2/physics-limits/h264-decode-past-ffmpeg.md) - consumes faster `rbsp` `BitReader` and CABAC `Engine`
- [h265-decode-simd-kernels](/quest/m2/physics-limits/h265-decode-simd-kernels.md) - consumes faster `rbsp` CABAC `Engine` and zero-copy `unescape`
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` `noalias`/`inbounds` metadata
