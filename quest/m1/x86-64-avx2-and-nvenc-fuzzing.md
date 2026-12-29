# [S] Add x86-64 AVX2/SSE2 fuzzing shards and kodecs-nvenc mock-driver fuzz targets

## Goal

Close two fuzzing blind spots in `.github/workflows/fuzz.yml`: run x86-64
fuzzing shards for SIMD-bearing codecs (`kodecs-h264`, `kodecs-opus`,
`kodecs-aac`, `kodecs-aec`, `kodecs-yuv`) so generated x86-64 AVX2/SSE2 paths
are fuzzed alongside ARM64 NEON, and add mock-driver libFuzzer targets with
regression replay for `kodecs-nvenc` (32k LoC, 2,309 `unsafe` tokens, which
already has `src/{cuda,decode,encode}/mock.rs` but zero fuzz targets).

Non-goals: running fuzzing on PRs or the merge queue (fuzzing stays nightly in
`.github/workflows/fuzz.yml`, while regression corpora replay in `just test`);
fuzzing live GPU drivers (use `kodecs-nvenc`'s offline mock driver, matching
`kodecs-vaapi`).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Add x86-64 AVX2/SSE2 fuzz coverage for SIMD codec targets and add
  mock-driver fuzz targets for `kodecs-nvenc` matching `kodecs-vaapi`
  (rejected: continuing to fuzz 59/60 targets exclusively on ARM64; leaving
  `kodecs-nvenc` unfuzzed despite existing mock drivers).

1. **Add x86-64 AVX2/SSE2 fuzzing shards in `.github/workflows/fuzz.yml`**:
   - Currently `.github/workflows/fuzz.yml:44` runs only `kernels` on x86-64
     (`public-async` / `ubuntu-24.04`) and all other 59 targets solely on
     `ubuntu-24.04-arm`.
   - Extend `.github/fuzz-targets.sh` and `.github/workflows/fuzz.yml` so
     SIMD-bearing codec targets (`access_units`, `encode`, `stream`,
     `differential`, `opus_decode`, `opus_encode`, `aac_decode`, `aac_encode`,
     `aac_sbr`, `aec_cancel`, `aec_limiter`, `aec_ns_agc2`, `aec_resample`,
     `yuv_convert`, `yuv_scale`, alongside `kernels`) also run on x86-64
     (`public-async` on upstream `main` / `ubuntu-24.04` elsewhere), keeping
     corpus caches keyed cleanly by `${{ runner.arch }}` (already present at
     `fuzz.yml:68,77`) and preserving `just lint`'s matrix-discovery check
     (`just/gate.just` `lint` recipe).
   - Key both the job name (`Fuzz (${{ matrix.target }}, ${{ runner.arch }})`
     at `fuzz.yml:41`) and the failure artifact upload name
     (`fuzz-${{ runner.arch }}-${{ matrix.target }}` at `fuzz.yml:154`) by
     `${{ runner.arch }}` so `actions/upload-artifact` v4+ never fails with an
     artifact-name conflict when both ARM64 and x86-64 crash on the same target
     in one run.
2. **Add `kodecs-nvenc` mock-driver fuzz targets (`kodecs-nvenc/fuzz/`)**:
   - Mirror `kodecs-vaapi/fuzz/` (`vaapi_h264`, `vaapi_h265`) and its
     `fuzz/regressions/` replay test:
     - Expose a `#[cfg(any(test, feature = "fuzz"))]` fuzz driver module in
       `kodecs-nvenc` driving `decode::Decoder` (H.264, H.265, and AV1 access
       units, plus mid-stream reconfig and error paths) and `encode::Encoder`
       (config + submit/receive/reconfigure lifecycle) over
       `kodecs-nvenc/src/{cuda,decode,encode}/mock.rs`.
     - Add `kodecs-nvenc/fuzz/Cargo.toml`, `kodecs-nvenc/fuzz/README.md`,
       `kodecs-nvenc/fuzz/regressions/README.md`, and fuzz targets
       `nvdec_h264`, `nvdec_h265`, `nvdec_av1`, and `nvenc_session` (auto-discovered
       by `.github/fuzz-targets.sh` and `just fuzz`).
     - Wire regression replay into `kodecs-nvenc` tests so `just test` and
       `just miri kodecs-nvenc` replay committed regression inputs offline.
3. **Verification**:
   - Smoke-run each new `kodecs-nvenc` fuzz target via
     `nix develop --command just fuzz <target> -- -max_total_time=15` on Linux.
   - Verify `.github/fuzz-targets.sh`, `just lint`, `just miri kodecs-nvenc`,
     and `nix develop --command just ci` pass cleanly.

## Hosts

- linux - run `just fuzz`, `just miri kodecs-nvenc`, and `just ci`.
- x86_64 - verify x86-64 AVX2/SSE2 fuzz target builds and smoke runs.

## Related

- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - simplifies `.github/workflows/fuzz.yml` corpus path handling
- [klaw-models](/quest/m2/shrink-rust-shells/klaw-models.md) - adds exhaustive `klaw` state-machine checks on `kodecs-nvenc`
