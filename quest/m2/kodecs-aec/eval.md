# [S] Wire kodecs-aec pipeline, run AECMOS-48k & moq evaluation, and prepare publish

## Goal

`kodecs-aec` wires the full front-end pipeline (resampler, AEC3, NS, AGC2,
soft-knee limiter, and live telemetry), passes automated synthetic-RIR +
AECMOS-48k verification and `wasm32 +simd128` budget benchmarks, passes an
uncommitted `[patch.crates-io]` evaluation in `moq-dev/moq` (`rs/moq-audio` and
browser `AudioWorklet`), and pauses for a maintainer keep/revise/drop verdict
before publishing to crates.io.

Non-goals: landing the uncommitted `[patch.crates-io]` override in
`moq-dev/moq`; publishing `kodecs-aec` to crates.io without an explicit
maintainer keep verdict.

## Plan

1. **Full pipeline wiring & verification harness**:
   - Wire the top-level `kodecs-aec` processor chaining render-reference analysis,
     capture high-pass filtering, sub-band splitting, AEC3, NS, band synthesis,
     full-band AGC2, and soft-knee limiting (matching `sonora 0.3.0`'s stage
     order) with configurable stage toggles, zero per-quantum heap allocations,
     and unified live telemetry (`erle_db`, `delay_ms`, `echo_return_loss_db`,
     `saturated`).
   - Add offline `just ci`-gated synthetic-RIR tests in `kodecs-aec-harness`
     measuring single-talk ERLE, double-talk near-end SNR and spectral
     distortion (catching fake-ERLE duckers that suppress near-end speech),
     non-linear speaker distortion, stereo capture/render, and delay jumps /
     clock skew across `host`, `asan`, `wasm32 +simd128`, and `simd` with zero
     external runtime or network dependencies.
   - Run non-intrusive AECMOS-48k scoring (external ONNX/Python scorer as used
     in `moq-dev/bench`) as a manual evaluation step rather than an offline
     `just ci` gate, recording the AECMOS-48k scores alongside the `moq`
     evaluation report.
   - Benchmark standalone `wasm32-unknown-unknown +simd128` size and latency
     against the 2026-12-25 `sonora 0.3.0` reference spike baseline
     (`101.5 KiB` brotli, `0.476 ms` per 10 ms quantum) via `swole bench -p
     kodecs-aec` and a `wasm32` size/speed script.
2. **Cold-start docs, examples, and crates.io metadata**:
   - Add crate-level `//!` rustdoc in `kodecs-aec/src/lib.rs` (documenting what
     Rattle proves about MIR versus what the synthetic-RIR / AECMOS-48k harness
     verifies, plus the isolated `mir2rs` runtime boundary), plain one-line
     docs on every public export, and
     `#[cfg(doctest)] #[doc = include_str!("../README.md")] struct ReadmeDoctests;`
     with zero `ignore` blocks.
   - Write `kodecs-aec/README.md`, add a self-contained runnable example under
     `kodecs-aec/examples/` exercising render/capture AEC3 + NS + AGC2 +
     limiting and telemetry readout, verify `kodecs-aec/Cargo.toml` sets
     `license = "BSD-3-Clause"` with `kodecs-aec/LICENSE` plus crates.io
     metadata (`readme`, `keywords`, `categories`, `authors`, `exclude`), and
     verify offline `cargo package`, `RUSTDOCFLAGS="-D warnings" cargo doc`,
     and `nix develop --command just ci`.
3. **Downstream `[patch.crates-io]` evaluation in `moq-dev/moq`**:
   - From the draft PR, test `kodecs-aec` against `moq-dev/moq` using an
     uncommitted local `[patch.crates-io]` / path override:
     - Replace `sonora` in `rs/moq-audio` with `kodecs-aec` (including the
       soft-knee limiter replacing hard `clamp(-1.0, 1.0)` clipping), verifying
       `moq-audio` tests and native CPU/ERLE/AECMOS parity.
     - Evaluate the `wasm32-unknown-unknown +simd128` `AudioWorklet` build
       alongside `kodecs-opus` (against the 2026-12-25 combined budget baseline
       of `233.7 KiB` brotli and `2.507 ms` per 20 ms frame) as the replacement
       for `moq-dev/moq`'s `quest/0.24/browser-wasm-aec.md` `sonora` wrapper.
   - Report the `moq` diff, ERLE/AECMOS scores, WASM bundle sizes, and quantum
     timings in the draft PR, then pause under PR `## Waiting` for a
     `Maintainer:` keep/revise/drop verdict before merging or publishing.
4. **On a keep verdict**:
   - Land with `release = false` still set in `.release-plz.toml`, then follow
     `.release-plz.toml`'s first-release procedure (manual first publish,
     `kodecs-aec-v<version>` tag, Trusted Publishing setup, then remove
     `release = false` and add `kodecs-aec` to root `README.md` and `llms.txt`).
   - On a drop verdict, stop before publishing, remove `kodecs-aec` and
     `kodecs-aec-harness` (along with their fuzz targets and root `Cargo.toml`,
     `.release-plz.toml`, and `just clippy` entries so no unused crate remains
     on `main`), and report the findings.

## Hosts

- linux - `just ci`, `kodecs-aec-harness`, and `wasm32` evaluation run on Linux
- x86_64 - proving any `.rt` edits requires x86-64 Linux (`azure-x64`)

## Required

- [Implement native Rattle AEC3 PBFDAF, shadow filter, RES, and delay alignment](/quest/m2/kodecs-aec/aec3-and-delay.md) - provides echo cancellation and delay alignment
- [Implement native Rattle noise suppression (NS) and AGC2 in kodecs-aec](/quest/m2/kodecs-aec/ns-and-agc2.md) - provides noise suppression and adaptive gain control

## Closes

- [#582](https://github.com/moq-dev/kodecs/issues/582)

## Related

- [Extract sans-IO kodecs-flv](/quest/m2/kodecs-flv.md) - sibling crate using the same pre-publish `moq` evaluation gate
- [#556](https://github.com/moq-dev/kodecs/issues/556) - sibling native-Rattle `kodecs-aac` audio codec
