# [M] Scaffold kodecs-aac, graduate rattle2 AAC kernels, and implement AAC-LC decoder

## Goal

A native Rattle `kodecs-aac` crate (`release = false` in `.release-plz.toml`)
graduates `aac_bits_spike` and `aac_dsp_spike` from `kixel-ai/rattle2` and
decodes AAC-LC (`mp4a.40.2`, `.02`, `mp4a.67`, mono through 7.1 + PCE, raw AU
and ADTS) to zero-alloc planar and interleaved `f32` PCM on native and
`wasm32 +simd128`, verified against ISO/IEC 14496-26 and FFmpeg 9.0 in a
dedicated `kodecs-aac-harness` crate.

Non-goals: HE-AAC v1 SBR and HE-AAC v2 PS decoding (`he-aac-sbr-ps.md`);
AAC-LC encoding (`aac-lc-encoder.md`); evaluating in `moq-dev/moq` or
publishing to crates.io (`eval.md`).

## Plan

Follow the epic's shared rules for clean-room licensing, Rattle MIR proof
boundaries, `mir2rs` targets, and release gating.

1. **Workspace scaffold & `release = false` hygiene**:
   - Add `kodecs-aac` and `kodecs-aac-harness` (internal test/bench harness,
     `publish = false`, matching `kodecs-opus-harness`) to root `Cargo.toml`
     (`members` and `default-members`) inheriting workspace `edition`,
     `repository`, `rust-version`, and `lints`. Do **not** blindly inherit
     workspace `license` (`MIT OR Apache-2.0`) on `kodecs-aac`: set
     `license = "Apache-2.0"` with a `kodecs-aac/LICENSE` file (matching
     `kodecs-srt/Cargo.toml:5-6`) if any code or tables are derived from
     Apache-2.0-only AOSP `libxaac`, `license = "MIT"` with a `LICENSE` file
     (matching `kodecs-rtmp/Cargo.toml:5-7`) if code or tables are derived only
     from MIT `oxideav-aac`, or `license = "MIT OR Apache-2.0"` only if nothing
     is copied or translated from either reference; `kodecs-aac-harness` may
     keep `license.workspace = true`.
   - Add `kodecs-aac` with `release = false` in `.release-plz.toml` (not
     `publish = false` in `Cargo.toml`). Check `just/gate.just`'s `llms.txt`
     check (`just/gate.just:164-170`) and ensure it skips `.release-plz.toml`
     `release = false` crates (or lands cleanly alongside `kodecs-mp4`/`kodecs-flv`
     if already updated) so unreleased `kodecs-aac` does not trip `just lint`.
   - Add `kodecs-aac` to `just clippy`'s `wasm32-unknown-unknown` compile gate.
2. **Graduate `aac_bits_spike` and `aac_dsp_spike` from `kixel-ai/rattle2`**:
   - Bring `rattle/aac_bits_spike` (`AudioSpecificConfig`, ADTS header,
     canonical Huffman codebooks 1–11 + escape codes) and `rattle/aac_dsp_spike`
     (1024- and 8x128-point IMDCT/MDCT with KBD/sine windowing and overlap-add,
     plus 32-band analysis and 64-band synthesis SBR QMF) into `kodecs-aac`'s
     native Rattle sources with `targets = ["host", "asan", "wasm32", "armv7",
     "simd"]` in `snek.toml`.
   - Migrate the `f64` reference tests and parity vectors from `rattle2`
     (`generated/aac_dsp_spike/tests/reference.rs`, `parity/aac/`) into
     `kodecs-aac-harness` (leaving spike retirement in `kixel-ai/rattle2` for
     `eval.md` once all graduated kernels are exercised end-to-end).
3. **Complete the AAC-LC decoder**:
   - Implement the remaining ISO/IEC 14496-3 AAC-LC bitstream and decode tools
     in proven `#![total]` / `#![never_panics]` `.rt` modules: SCE, CPE, LFE,
     DSE, FIL, and PCE syntactic elements (mono through 7.1), scalefactors,
     inverse quantization, M/S stereo, intensity stereo, PNS, TNS, pulse data,
     and long/eight-short windowing + overlap-add using the graduated IMDCT.
   - Fix output sample rate and channel layout at `Decoder::new` from
     `AudioSpecificConfig` (accepting explicit/implicit SBR/PS configs cleanly
     so `he-aac-sbr-ps.md` extends the same constructor without breaking the
     shape contract; rejecting 960-sample frames, coupling channels, >8
     channels, unsupported core object types, and mid-stream config/shape shifts
     loudly).
   - Provide raw AU and ADTS framing support and zero-alloc caller-owned planar
     and interleaved `f32` output APIs (`swole` zero-alloc check on decode).
4. **Verification**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux.
   - Verify bit-exact parity across interpreter, debug, release, ASan, `wasm32`
     (`+simd128` and scalar), SSE2/AVX2/NEON, and verify AAC-LC conformance
     streams against ISO/IEC 14496-26 tolerances and FFmpeg 9.0 in
     `kodecs-aac-harness`.
   - Add unique-basename fuzz targets (`kodecs-aac/fuzz/fuzz_targets/aac_asc.rs`,
     `aac_adts.rs`, `aac_decode.rs`, discovered automatically by
     `.github/fuzz-targets.sh`) with `tests/fuzz.rs` replay.
   - Verify offline `cargo package` unpacks and passes tests with plain `cargo`
     and no `snek`, and `nix develop --command just ci` passes.

## Hosts

- linux - `just ci`, `kodecs-aac-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Related

- [#556](https://github.com/moq-dev/kodecs/issues/556) - part 1 of 4 (closes in `eval.md`)
- [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) - source of `aac_bits_spike` and `aac_dsp_spike`
