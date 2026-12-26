# [S] Evaluate kodecs-aac in moq, polish docs, retire rattle2 spikes, and prepare publish

## Goal

`kodecs-aac` has cold-start docs, runnable examples, and crates.io metadata,
passes an uncommitted `[patch.crates-io]` evaluation in `moq-dev/moq` (across
`moq-audio` and `@moq/browser` `wasm32 +simd128`), files retirement of
`aac_bits_spike` and `aac_dsp_spike` in `kixel-ai/rattle2`, and pauses for a
maintainer keep/revise/drop verdict before publishing to crates.io.

Non-goals: landing the uncommitted `[patch.crates-io]` override in
`moq-dev/moq`; publishing `kodecs-aac` to crates.io without an explicit
maintainer keep verdict.

## Plan

1. **Cold-start docs, examples, and crates.io metadata**:
   - Add crate-level `//!` rustdoc in `kodecs-aac/src/lib.rs` (documenting what
     Rattle proves about MIR versus what is differentially tested against `f64`
     / ISO/IEC 14496-26 / FFmpeg 9.0, plus the isolated `mir2rs` runtime
     boundary), plain one-line docs on every public export, and
     `#[cfg(doctest)] #[doc = include_str!("../README.md")] struct ReadmeDoctests;`
     with zero `ignore` blocks.
   - Write `kodecs-aac/README.md` covering AAC-LC / HE-AAC v1 / HE-AAC v2
     decode, AAC-LC encode, fixed `Decoder::new` output contract, 1024-sample
     encoder priming delay, clean-room notices, and `wasm32 +simd128` usage.
   - Add a self-contained runnable example under `kodecs-aac/examples/`
     exercising encode -> decode round-trip and `AudioSpecificConfig` handling.
   - Complete `kodecs-aac/Cargo.toml` crates.io metadata (`readme`, `keywords`,
     `categories`, `authors`, `exclude`), verify `kodecs-aac`'s SPDX `license`
     field and `LICENSE` file match every derived upstream notice (`Apache-2.0`
     if any code/tables came from `libxaac`), verify `cargo package -p
     kodecs-aac` builds and passes tests offline with plain `cargo` and no
     `snek`, and confirm `RUSTDOCFLAGS="-D warnings" cargo doc -p kodecs-aac
     --no-deps` and `nix develop --command just ci` pass.
2. **Downstream `[patch.crates-io]` evaluation in `moq-dev/moq`**:
   - From the draft PR, test `kodecs-aac` against `moq-dev/moq` using an
     uncommitted local `[patch.crates-io]` / path override:
     - Rewire `rs/moq-audio` AAC encode and decode onto `kodecs-aac` (removing
       `symphonia-codec-aac` and `oxideav-aac`), running `moq-audio` tests and
       measuring compile time, binary size, and encode/decode speed.
     - Build the `wasm32-unknown-unknown +simd128` fallback path for
       `@moq/browser` (alongside `kodecs-opus`) and measure total brotli WASM
       bundle size and decode/encode latency against `@moq/libav` (`2.02 MiB`)
       on AAC-LC (`mp4a.40.2`), HE-AAC v1 (`mp4a.40.5`), and HE-AAC v2
       (`mp4a.40.29`).
   - Report the `moq` diff, conformance metrics, bundle sizes, and latency
     numbers in the draft PR, then pause under PR `## Waiting` for a
     `Maintainer:` keep/revise/drop verdict before merging or publishing.
3. **On a keep verdict**:
   - Land with `release = false` still set in `.release-plz.toml`, then follow
     `.release-plz.toml`'s first-release procedure (manual first publish,
     `kodecs-aac-v<version>` tag, Trusted Publishing setup, then remove
     `release = false` and add `kodecs-aac` to root `README.md` and `llms.txt`).
   - File a follow-up retirement issue in `kixel-ai/rattle2` to retire
     `rattle/aac_bits_spike`, `rattle/aac_dsp_spike`, and `parity/aac/` now
     that their vectors live permanently in `kodecs-aac-harness`.
   - On a drop verdict (maintainer decision 2026-12-26): stop before publishing,
     keep `kodecs-aac` and `kodecs-aac-harness` in-tree on `main` with
     `release = false` in `.release-plz.toml`, and report the findings.

## Hosts

- linux - `just ci`, `kodecs-aac-harness`, and `wasm32` evaluation run on Linux
- x86_64 - proving any `.rt` edits requires x86-64 Linux (`azure-x64`)

## Required

- [Add HE-AAC v1 (SBR) and HE-AAC v2 (PS) decoding to kodecs-aac](/quest/m2/kodecs-aac/he-aac-sbr-ps.md) - completes HE-AAC v1/v2 decode needed to replace `@moq/libav`
- [Implement AAC-LC encoder in kodecs-aac](/quest/m2/kodecs-aac/aac-lc-encoder.md) - completes AAC-LC encode needed by `moq-audio` and `@moq/browser`

## Closes

- [#556](https://github.com/moq-dev/kodecs/issues/556)

## Related

- [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) - spike whose `aac_bits_spike` and `aac_dsp_spike` are retired once this lands
- [Extract sans-IO kodecs-flv](/quest/m2/kodecs-flv.md) - sibling crate using the same pre-publish `moq` evaluation gate
