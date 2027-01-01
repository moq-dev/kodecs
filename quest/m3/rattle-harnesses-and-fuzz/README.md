# Migrate all test harnesses, reference oracles, fuzz targets, models, and benchmarks to native Rattle

## Goal

Retire the remaining ~100 kLoC of hand-written non-production Rust across
`moq-dev/kodecs` — all 6 unpublished harness/reference crates
(`kodecs-rbsp-harness`, `kodecs-aac-harness`, `kodecs-aec-harness`,
`kodecs-opus-harness`, `kodecs-h264-harness`, `kodecs-h264-reference`), all
66+ `cargo-fuzz` libFuzzer targets (`*/fuzz/fuzz_targets/*.rs` and
`*/src/fuzz*.rs`), in-crate unit/integration tests (`*/tests/*.rs`), `klaw`
state-machine models, and `swole` benchmarks (`*/benches/*.rs`) — onto native
Rattle `.rt` test, fuzz, and benchmark suites once `snek` ships a dual-backend
runner (`mir2llvm` native + `mir2rs` generated-Rust verification) supporting
`#[test]` with `[foreign]` C libraries, native `snek fuzz`, and
`snek bench --swole`
([kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935),
[kixel-ai/snek#869](https://github.com/kixel-ai/snek/issues/869)).

**Critical `mir2rs` verification invariant (`AGENTS.md`):** Because every
`kodecs-*` crate continues to ship `mir2rs`-generated Rust to crates.io,
retiring hand-written Rust harnesses MUST NOT drop oracle, SIMD (SSE2/AVX2/
NEON/`wasm32 +simd128` scalar-vs-SIMD), 32-bit (`armv7`), Miri, or fuzz
verification of the **shipped `mir2rs` generated Rust**! Every quest in this
epic is gated on `snek`'s runner executing the `.rt` conformance/oracle/parity/
Miri suites against **both** `mir2llvm` AND the `mir2rs`-generated Rust (via
`snek test` / materialized `.crate` verification) so no `mir2rs` lowering bug
can ever ship untested.

Non-goals: dropping differential oracle testing against C reference codecs
(OpenH264, FFmpeg, x264, libvmaf, libopus 1.6.1, libsrt, str0m — all stay
linked via `[foreign]` C FFI in native Rattle harnesses); dropping `mir2rs`
generated-Rust SSE2/AVX2/NEON/`wasm32`/32-bit/Miri verification; or deleting
Rust fuzz targets for any crate before its Rust shell is retired.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite):

- ✅ Split harness, reference-oracle, fuzz, and in-crate test/bench migration
  into four `[M]` quests gated on
  [kixel-ai/snek#935](https://github.com/kixel-ai/snek/issues/935) and
  [kixel-ai/snek#869](https://github.com/kixel-ai/snek/issues/869):
  1. [rbsp-aac-aec-opus-harnesses](/quest/m3/rattle-harnesses-and-fuzz/rbsp-aac-aec-opus-harnesses.md)
  2. [h264-h265-harness-and-reference](/quest/m3/rattle-harnesses-and-fuzz/h264-h265-harness-and-reference.md)
  3. [fuzz-targets-to-snek-fuzz](/quest/m3/rattle-harnesses-and-fuzz/fuzz-targets-to-snek-fuzz.md)
  4. [in-crate-tests-models-and-benches](/quest/m3/rattle-harnesses-and-fuzz/in-crate-tests-models-and-benches.md)
