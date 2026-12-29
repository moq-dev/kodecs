# [S] Add AAC, AEC, and Opus WASM size probes to bench-size and Nightly check

## Goal

Extend `scripts/bench-size.sh` and `scripts/bench-report.sh` so `kodecs` has
one canonical on-demand script measuring stripped native and `wasm32 +simd128`
(`raw`, `wasm-opt -Oz`, `brotli`, `gzip`) footprints for `kodecs-opus`,
`kodecs-aac`, and `kodecs-aec` alongside `kodecs-h264`, and extend
`scripts/bench-size.sh --check` (run by Nightly's `Compile benchmark size
probes` step) to compile-check every WASM probe as well as the native probes so
probes never drift silently from crate APIs.

Non-goals: regenerating committed `BENCHMARKS.md` before the `kodecs-h264`
Rattle port and audio footprint cleanups land (owned by
[refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md)); adding a
new workspace member crate for probes (`scripts/bench-size.sh` intentionally
stays outside the Cargo workspace); running full release/LTO/`wasm-opt` size
builds or enforcing hard byte thresholds in Nightly or merge-queue CI (size
measurements stay on-demand in `just bench-report` and per-PR `## Validation`
so audio/WASM PRs like `#822` and `#823` share one repeatable measurement
command instead of throwaway scripts).

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Extend `scripts/bench-size.sh` (on-demand native + `wasm32 +simd128` size
  probes for `kodecs-opus`, `kodecs-aac`, and `kodecs-aec`, plus Nightly
  `--check` compile-checking of both native and WASM probes) immediately rather
  than leaving each audio PR to write throwaway size probes or waiting until
  `BENCHMARKS.md` is regenerated (rejected: keeping throwaway per-PR scripts;
  duplicating full release+LTO+`wasm-opt` size builds in Nightly; regenerating
  `BENCHMARKS.md` before Wave 3 of `kodecs-h264` and audio size cleanups land).

1. **Add native stripped probes in `scripts/bench-size.sh`**:
   - Add deterministic, non-trivial probes (using literal frames/packets so
     LLVM cannot dead-code-strip the codec cores and decode-only probes pull no
     encoder code):
     - `aac-decode` (`kodecs-aac` raw/ADTS decode of real AAC-LC + HE-AAC
       packets, no encode path),
     - `aac-decode-encode` (`kodecs-aac` AAC-LC encode + decode round-trip),
     - `aec-process` (`kodecs-aec` `AudioProcessor` 10 ms capture + render
       processing).
   - Keep existing `h264-syntax`, `h264-decode`, `h264-decode-encode`,
     `opus-decode`, and `opus-decode-encode` rows unchanged.
2. **Expand the WASM probe suite to `wasm32 +simd128` across codecs**:
   - Keep the existing `h264-decode` `wasm32-unknown-unknown` probe (`wasm.rows`
     preserved for backward compatibility or extended cleanly with a per-probe
     array rendered by `scripts/bench-report.sh`), and add `wasm32 +simd128`
     (`RUSTFLAGS="-C target-feature=+simd128"`, `opt-level = "z"`, `lto = "fat"`,
     `codegen-units = 1`, `strip = "symbols"`) `cdylib` probes measuring
     `wasm-raw`, `wasm-opt -Oz` (passing `--enable-simd
     --enable-bulk-memory-opt --enable-nontrapping-float-to-int` — or matching
     every WebAssembly feature enabled by the pinned `rustc` on
     `wasm32-unknown-unknown`, since Rust 1.98 emits `i32.trunc_sat_f32_s` for
     saturating float-to-int casts in `kodecs-opus/src/float.rt`), `brotli -q 11`,
     and `gzip -9` for:
     - `h264-decode-simd128` (`kodecs-h264` `decode`),
     - `opus-decode-simd128` and `opus-decode-encode-simd128` (`kodecs-opus`),
     - `aac-decode-simd128` and `aac-decode-encode-simd128` (`kodecs-aac`),
     - `aec-process-simd128` (`kodecs-aec`).
   - Update `scripts/bench-size.sh --check` (invoked by Nightly's `Compile
     benchmark size probes` step in `.github/workflows/nightly.yml`) so it runs
     `cargo check --target wasm32-unknown-unknown` (with `+simd128` where
     applicable; `flake.nix` already includes the `wasm32-unknown-unknown`
     target in `rust-toolchain`) on every WASM probe in addition to checking
     the native probes, catching API drift in Nightly automatically.
3. **Update `scripts/bench-report.sh` Markdown rendering**:
   - Render the expanded native and `wasm32 +simd128` probe tables cleanly in
     `scripts/bench-report.sh` (verify with `BENCH_REPORT_SKIP_RUN=1` or a
     fixture JSON so `scripts/bench-report.sh` stays tested without committing
     a premature `BENCHMARKS.md` churn).
4. **Verification**:
   - Run `nix develop --command scripts/bench-size.sh .tmp/size-check.json --check`
     and `nix develop .#bench --command scripts/bench-size.sh .tmp/size.json` on
     Linux, confirming every native and `wasm32 +simd128` probe compiles,
     passes `wasm-opt -Oz`, and emits valid JSON (`jq .`).
   - Verify `nix develop --command just ci` passes cleanly.

## Hosts

- linux - run `scripts/bench-size.sh --check`, full `scripts/bench-size.sh` in `.#bench`, and `just ci`.

## Related

- [audio-inplace-init-size](/quest/m1/audio-inplace-init-size.md) - consumes AAC/AEC native and WASM size probes
- [opus-avx2-and-alloc-cleanup](/quest/m1/opus-avx2-and-alloc-cleanup.md) - consumes Opus native and WASM size probes
- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) - regenerates `BENCHMARKS.md` with the expanded probe suite once H.264 Wave 3 and audio footprint cleanups land
