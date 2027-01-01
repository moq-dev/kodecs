# [M] Rewrite kodecs-{rbsp,aac,aec,opus}-harness into native Rattle test and benchmark suites

## Goal

Replace the four Rust audio/RBSP test and oracle harness crates
(`kodecs-rbsp-harness` 778 LOC, `kodecs-aac-harness` 2,009 LOC,
`kodecs-aec-harness` 2,854 LOC, `kodecs-opus-harness` 6,399 LOC including C
`libopus 1.6.1` oracle and 12/12 RFC 8251 vectors) with native Rattle `#[test]`
and `swole` benchmark crates run via `snek test --native` and
`snek bench --swole` (`mir2llvm` + `[foreign]` C `libopus` / FFmpeg linking),
deleting all Rust code from those four crates.

Non-goals: weakening bit-exact libopus 1.6.1 parity, RFC 8251 vector checks,
AAC FFmpeg/reference PCM checks, or synthetic-room AEC regression checks;
migrating H.264/H.265 harnesses (owned by
[h264-h265-harness-and-reference](/quest/m3/rattle-harnesses-and-fuzz/h264-h265-harness-and-reference.md)).

## Plan

1. **Port `kodecs-rbsp-harness`, `kodecs-aac-harness`, `kodecs-aec-harness`, and `kodecs-opus-harness` to `.rt`**:
   - Rewrite `kodecs-rbsp-harness` (`bits`, `engine`, `units`) as native `.rt`
     tests over `rattle/rbsp`.
   - Rewrite `kodecs-aac-harness` (`fixtures`, `he`, `quality`, `loas`, FFmpeg
     reference oracle via `[foreign]`) and `kodecs-aec-harness` (`scene`
     synthetic room simulator + native/WASM probes) in `.rt`.
   - Rewrite `kodecs-opus-harness` (`vectors`, `stream`, `libopus` `[foreign]`
     binding to pinned C libopus 1.6.1, and `swole` Opus benchmarks) in `.rt`,
     keeping scalar/SIMD/WASM parity checks intact.
2. **Update `just/gate.just`, `just/nightly.just`, `quest.toml`, and `Cargo.toml`**:
   - Wire the four native Rattle harnesses into `just test` and `just bench`
     and remove them from Cargo workspace members once retired.
3. **Verification**:
   - Run `nix develop --command just ci`, `snek test --native` AND `snek test`
     against `mir2rs`-generated Rust (including SSE2/AVX2/NEON/`wasm32 +simd128`
     scalar-vs-SIMD, 32-bit `armv7`, and Miri) across all four harnesses
     (12/12 RFC 8251 bit-exact, AAC reference PCM/FFmpeg, AEC synthetic rooms),
     and `snek bench --swole` for Opus/AEC/AAC.

## Hosts

- linux - run dual-backend (`mir2llvm` + `mir2rs`) Rattle harness suites, Miri, `snek bench --swole`, and `just ci`.

## Required

- [kodecs-mp4-rtsp-aec-remaining](/quest/m2/shrink-rust-shells/kodecs-mp4-rtsp-aec-remaining.md) - moves `kodecs-aec`'s `AudioProcessor` / `dsp.rs` pipeline into `.rt` so the `.rt` AEC harness calls it directly

## Waiting

- kixel-ai/snek: [kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935) (dual-backend `mir2llvm` + `mir2rs` `#[test]`/Miri/SIMD parity runner with `[foreign]` C libraries and `snek bench --swole`) and [kixel-ai/snek#869](https://github.com/kixel-ai/snek/issues/869) (hosted `[foreign]` linking) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 935 869 -R kixel-ai/snek --json state` and `snek.toml`
