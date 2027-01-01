# [M] Pool kodecs-h265 decoder buffers, adopt avx2-roots, and add native size budgets

## Goal

Eliminate `kodecs-h265`'s ~30 MB/frame 4K per-picture allocation/zeroing churn
by pooling decoder buffers across frames, switch `kodecs-h265/snek.toml` from
crate-wide `avx2 = true` to `avx2 = "leaves"` + `avx2-roots`, add native
x86-64/aarch64 size probes and budgets (`h265-syntax` and `h265-decode`) to
`scripts/bench-size.sh` and `scripts/size-budgets.json`, benchmark ARM64 and
x86-64 `h265_decode` vs FFmpeg, and evaluate gating/splitting decoder MIR
exports so syntax-only consumers do not compile 5.1 kLoC of software decoder.

Non-goals: expanding HEVC profile scope beyond progressive 8-bit 4:2:0 Main
profile; relaxing 136/136 bit-exact ITU-T H.265.1 conformance.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Plan H.265 decoder buffer pooling, `avx2-roots`, native size budgets, and
  syntax-only codegen evaluation as an `m2` quest.**

1. **Recycle per-frame decoder buffers (`kodecs-h265/src/decode/decoder.rs:530-564`, `filter.rt:244-258`)**:
   - Pool and reuse `Frame`, `Picture`, `Inter`, `Reconstruction`, and `Filter`
     (`cells` ~8.3 MB + `before` ~9 MB at 4K) across decoded pictures when
     dimensions match (matching `kodecs-h264`'s `Decoder::recycle` pattern at
     `kodecs-h264/src/decode/decoder.rs:619-627`).
   - Also acquire fallible buffers before mutating `self.dpb` in
     `Decoder::start` (`decoder.rs:522-570`), so a non-IRAP OOM leaves the picture
     buffer as it was. Still commit `self.tracker` when that fails: later picture
     order counts follow a lost picture's. Test with 16 LSB values and pictures
     8 apart: after an OOM at count 16, the next picture must get 24, not 8.
   - Avoid full-plane SAO `self.before` copies (`filter.rt:435-436`) where
     row-band or CTU-strip buffering preserves bit-exact 136/136 MD5 parity.
2. **Switch `kodecs-h265/snek.toml:6` to `avx2 = "leaves"` + `avx2-roots`**:
   - Replace crate-wide `avx2 = true` with `avx2 = "leaves"` and explicit
     decode SIMD `avx2-roots` (matching `kodecs-h264/snek.toml:7-24`), stopping
     SSE2+AVX2 duplication across the parser, DPB, and writer.
   - Evaluate whether syntax-only builds (`default-features = false`, used by
     `kodecs-vaapi`, `kodecs-vkvideo`, `kodecs-nvenc`, `kodecs-videotoolbox`,
     `kodecs-mp4`, `kodecs-mpegts`) can gate the ~5.1 kLoC software decoder
     module/exports behind `#[cfg(feature = "decode")]` (or file an upstream
     `kixel-ai/snek` issue if `mir2rs` cannot emit feature-gated exports).
3. **Add native size budgets & x86-64/ARM64 benchmarks vs FFmpeg**:
   - Add `h265-syntax` (default features) and `h265-decode` (`--features decode`)
     native x86-64 and aarch64 probes to `scripts/bench-size.sh` and
     `scripts/size-budgets.json` (while also checking if `kodecs-aac`'s
     post-`#981`/`#996` `332 KiB` x86-64 size benefits from `avx2 = "leaves"`).
   - Run before/after `h265_decode` benchmarks against FFmpeg on both ARM64 and
     x86-64 Linux, recording timing and binary-size deltas in PR `## Validation`.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h265/mir/`
     records.
   - Run `nix develop --command just ci`, `just reference` (136/136 ITU-T
     H.265.1 MD5 + 11/11 Main 10 refusals), `just miri kodecs-h265`, and
     `just rattle-package kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, ARM64/x86-64 `h265_decode` benchmarks, `bench-size.sh --check-budgets`, `just reference`, `just ci`, and `just rattle-package`.
- x86_64 - measure x86-64 `avx2-roots` decode speed and native binary sizes.

## Related

- [h264-h265-parser-oom-atomicity](/quest/m1/h264-h265-parser-oom-atomicity.md) - `m1` `kodecs-h265` stale `Parser::pps()` fix
- [h265-export-parameter-set-methods](/quest/m2/rattle-advanced-features/h265-export-parameter-set-methods.md) - sibling `kodecs-h265` Rattle export quest
