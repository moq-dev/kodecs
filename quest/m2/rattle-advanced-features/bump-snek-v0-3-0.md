# [M] Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds

## Goal

Update `kodecs`'s pinned `snek` toolchain from `snek-v0.2.0` to `snek-v0.3.0`
in `snek.toml` and `nix/snek-v0.3.0.json` (which `flake.nix` and the Windows
Nightly workflow already read dynamically), adopting the upstream `snek`
manifest/packaging changes (kebab-case `snek.toml` keys `#891`, required
`[rattle.hosts.*].manifest` `#881`, rpkg schema v2 `#887`, host-independent
`mir/sources.sha256` `#861`, private SIMD test overrides `#819`, and
fail-closed MIR freshness `#879` if shipped in `snek-v0.3.0`), per-function
AVX2 + SSSE3/SSE4.1 lowering,
uniform SIMD shifts, borrowed safe-boundary ergonomics, macOS ARM64 proving,
and `snek tv` (`mir2llvm-tv`) where applicable, while deleting the `mir2rs`
workarounds `snek-v0.3.0` makes obsolete.

Non-goals: bumping `snek` before `snek-v0.3.0` is published with attested
platform archives; or rewriting `just/rattle.py` gate concurrency (owned by
rattle-gate-and-packaging).

## Plan

1. **Bump the `snek` pin atomically**:
   - Update `[upstream.snek]` in root `snek.toml` and replace
     `nix/snek-v0.2.0.json` with `nix/snek-v0.3.0.json` (holding all four
     platform `SHA256SUMS` entries; `flake.nix` and `.github/workflows/nightly.yml`
     already read the release tag and URL from `snek.toml` and hashes from
     `nix/<release-tag>.json` — do not duplicate hardcoded pins in those files).
   - Update `[rattle]` commit and host compiler/stdlib hashes in root
     `snek.toml` if `snek-v0.3.0` advances the pinned Rattle stdlib bundle,
     and refresh tracked `mir/` records across affected Rattle crates via
     `just rattle-prove`.
2. **Delete obsolete `mir2rs` workarounds unlocked by `snek-v0.3.0`**:
   - **`rattle/kodecs_yuv/src/color.rt:77-86`** (`lower` & `stack`): delete
     the `u16x16 -> u32x8` bitcast-shift-mask workaround now that uniform SIMD
     shifts lower to scalar runtime calls (`kixel-ai/snek` `2b6f03a385`), and
     verify native + `wasm32 +simd128` speed and accuracy tests.
   - **Per-function AVX2 + SSSE3/SSE4.1 lowering (`kixel-ai/snek` `a42d37caae`)**:
     verify `kodecs-h264`, `kodecs-aac`, `kodecs-aec`, `rattle/kodecs_yuv`,
     and `rattle/rbsp` SIMD parity tests and binary sizes improve without
     regressions, and re-evaluate per-function AVX2 on `kodecs-opus`'s four
     lane-vectorized kernels (reverted from crate-wide `avx2 = true` by
     [#848](https://github.com/moq-dev/kodecs/pull/848), whose
     `## Validation` records the size and `celt-10ms` baselines,
     isolating any forced-dispatch test in its own test binary rather than
     `--lib`).
   - **Safe-boundary borrowed arrays/`NonZero`/`Range` (`97052c7cf2`) &
     borrowed `Value` structs (`kixel-ai/snek#629` / PR #639 if included in
     `snek-v0.3.0`)**: delete the manually duplicated Rust reimplementations of
     `Sps::visible_rectangle`, `Sps::max_dpb_size`,
     `SpsMetadata::visible_rectangle`, and `Pps::scaling_lists` in
     `rattle/kodecs_h265/src/parser.rs:365-466` once `&self` methods on
     `Vec`-containing `Value` structs are accepted across the `mir2rs`
     boundary (otherwise leave a follow-up note pointing to `kixel-ai/snek#629`).
   - **Automatic `RefUnwindSafe` on opaque `mir2rs` handles
     ([kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699))**:
     if included in `snek-v0.3.0` (or the subsequent release), remove the
     manual `impl std::panic::RefUnwindSafe for api::*` workarounds across
     `kodecs-rtmp/src/lib.rs:49-56`, `kodecs-mpegts/src/lib.rs:60-62`,
     `kodecs-h264`, `kodecs-opus`, and the other crates touched by
     [rattle-ref-unwind-safe](/quest/m0/rattle-ref-unwind-safe.md) so generated
     impls do not collide with `E0119`.
   - Update `AGENTS.md` / `just/rattle.py` proving-host notes if `aarch64-darwin`
     proving ships in `snek-v0.3.0`.
3. **Keep SIMD test overrides private (`kixel-ai/snek#675`)**:
   - Declare both `cargo::rustc-check-cfg=cfg(mir2rs_scalar)` and
     `cargo::rustc-check-cfg=cfg(mir2rs_test_sets)` across all 13 Rattle crate
     `build.rs` files (currently only 3 — `kodecs-aac/build.rs:19`,
     `kodecs-aec/build.rs:19`, `kodecs-rbsp-harness/build.rs:7` — declare
     `mir2rs_scalar`, and 0 declare `mir2rs_test_sets`; the other 10 are
     `kodecs-flv/build.rs`, `kodecs-h264/build.rs`, `kodecs-mp4/build.rs`,
     `kodecs-mpegts/build.rs`, `kodecs-opus/build.rs`, `kodecs-rtmp/build.rs`,
     `kodecs-rtsp/build.rs`, `kodecs-srt/build.rs`,
     `rattle/kodecs_h265/build.rs:86`, `rattle/kodecs_yuv/build.rs`), dropping
     stale `unexpected_cfgs` suppressions where no longer needed. Keep per-crate
     `build.rs` declarations so standalone crates.io tarballs build
     warning-free, and add them to `Cargo.toml:70` if workspace harnesses
     inspect the cfgs directly.
   - Gate `kodecs-aac::internals::allow_avx2` (`kodecs-aac/src/lib.rs:54-60`)
     and `kodecs-h264`'s `vectors` / `internals::{Vectors, with_vectors}`
     (`kodecs-h264/src/decode/mc.rs:12-15`,
     `kodecs-h264/src/decode/mc/vectors.rs:5,20-48`,
     `kodecs-h264/src/internals.rs:15`) behind `mir2rs_test_sets` (plus `test`
     for `kodecs-h264`'s in-crate unit tests). Also update
     `kodecs-h264/src/lib.rs:55-79` (`mod simd::choice`, which calls
     `crate::simd_runtime::allow_avx2(true)` under
     `any(test, fuzzing, feature = "internals")` as a workaround for
     `kixel-ai/snek#653`, closed by `kixel-ai/snek#675`): either remove the
     `simd_runtime`/`mod choice` workaround (`kodecs-h264/src/lib.rs:55-79`,
     `kodecs-h264/build.rs:76`, `kodecs-h264/src/decode/mc/tests.rs:5-10`) so
     `kodecs-h264/src/decode/mc/vectors.rs:5` calls `crate::simd::allow_avx2`
     directly, or gate `mod choice` on `any(test, mir2rs_test_sets)`. Ensure
     ordinary `--all-features` builds and `demo/wasm`
     (`demo/wasm/Cargo.toml:15`, which enables `kodecs-h264/internals`) never
     expose `allow_avx2` or `with_vectors`.
   - Pass `--cfg mir2rs_test_sets` only to the dedicated dual-set
     test/parity/fuzz invocations (or split SSE2/AVX2 runs); remember
     `just/gate.just:397-400` runs `swole test -- ... --tests --examples --all-features --locked`
     without `--cfg mir2rs_test_sets`, so external harness targets must compile
     cleanly without it and run dual-set coverage via dedicated invocations in
     `just/gate.just:397-408`:
     - `kodecs-h264-harness/tests/sse2.rs:5,12` (gate on `mir2rs_test_sets` and
       invoke `--package=kodecs-h264-harness --test sse2` with
       `--cfg mir2rs_test_sets` on x86-64 in `just/gate.just`, or run a
       separate non-AVX2 build)
     - `kodecs-aac-harness/parity.sh:4-5`
       (`kodecs-aac-harness/examples/parity.rs:4,101,103`, invoked from
       `just/gate.just:402-403`; keep wasm32 builds at
       `kodecs-aac-harness/parity.sh:6-7` building without `allow_avx2`)
     - `kodecs-aac-harness/tests/reference.rs:77,239` (gate the `allow_avx2`
       override path behind `mir2rs_test_sets`, wire a dedicated
       `--cfg mir2rs_test_sets` run in `just/gate.just`, and serialize the two
       `allow_avx2`-mutating tests in `reference.rs` so they cannot race on the
       process-wide switch)
     - `just/fuzz.just:85` (inject `--cfg mir2rs_test_sets` into `RUSTFLAGS`
       only when `$target == kernels`, so `.github/workflows/fuzz.yml:43-44,129-135`
       inherits it for both `Fuzz` and `Minimize corpus`) for
       `kodecs-h264/fuzz/fuzz_targets/kernels.rs:5,103` (gating `each_vectors`
       in `kodecs-h264/src/decode/mc/fuzz.rs:3,50` on
       `any(test, mir2rs_test_sets)` so the other `kodecs-h264` fuzz targets
       still build under `--cfg fuzzing` without `--cfg mir2rs_test_sets`)
   - Align `kodecs-rbsp-harness/src/test.rs:16` from
     `not(target_feature = "avx2")` to
     `not(all(target_feature = "avx2", target_feature = "fma"))` to match
     `kixel-ai/snek#675`'s tightened dispatch cfg.
   - Keep in-crate `#[cfg(test)]` `allow_avx2` callers (`kodecs-h264`,
     `kodecs-aec/src/test.rs:72-77`,
     `kodecs-rbsp-harness/src/test.rs:7,12`, `rattle/kodecs_yuv/src/test.rs:93-95`)
     functional under `cfg(test)`.
4. **Adopt breaking `snek` manifest, MIR schema v2, and fail-closed freshness changes (`#861`, `#879`, `#881`, `#887`, `#891`)**:
   - **Kebab-case `snek.toml` keys (`kixel-ai/snek#702`, `#891`)**: rename
     `crates_dir` -> `crates-dir` and `mir_url` -> `mir-url` in root
     `snek.toml`, and `avx2_roots` -> `avx2-roots` in every crate `snek.toml`
     (live manifests fail closed on legacy underscore keys).
   - **Required `manifest` key in `[rattle.hosts.*]` (`kixel-ai/snek#706`, `#881`)**:
     add `manifest` beside `commit`, `compiler`, and `stdlib` for each host in
     root `snek.toml` (copied from the released `snek` `snek.toml`), or drop
     `[rattle]` to use `snek`'s built-in pins.
   - **Fail-closed MIR freshness (`kixel-ai/snek#691`, `#879`, if shipped in `snek-v0.3.0`)**:
     check what `.gitattributes` `-text` rules `snek prove --write` requires
     across all Rattle crate directories (both `rattle/**` and top-level
     `kodecs-*/` — not `rattle/**` alone, since 11+ of 14 Rattle crates live at
     top level), update each crate's `build.rs` from
     `snek/tests/consumer/build.rs` so it verifies
     `src/generated/manifest.sha256` and `mir/sources.sha256`, add
     `/mir/sources.sha256` to `include` in every published Rattle crate's
     `Cargo.toml`, and set `SNEK_ALLOW_MATERIALIZED=1` in release/packaging
     steps that build after `snek rs materialize`. Close `#879` in the PR only
     if `snek-v0.3.0` actually ships `kixel-ai/snek#691`; otherwise leave `#879`
     open for the next pin bump.
   - **rpkg schema v2 & host-independent `mir/sources.sha256` (`kixel-ai/snek#705`, `#887`; `kixel-ai/snek#717`, `#861`)**:
     regenerate and commit `mir/rpkg.sha256` and `mir/sources.sha256` across
     all Rattle crates via `just rattle-prove` (and ensure `Release` uploads
     the v2 `.rpkg.zst` objects).
   - Note: `kixel-ai/snek#707` (`#893`, C FFI status/out-pointer ABI) does not
     apply because `kodecs` has zero `snek ffi` callers.
5. **Verification**:
   - Run `nix develop --command just ci`, `just rattle-package`,
     `cargo check --workspace --all-features`, `just demo-build`, `just bench`
     (spot-checking H.264/Opus/YUV SIMD), a negative consumer check verifying
     `allow_avx2` and `with_vectors` are unavailable without
     `--cfg mir2rs_test_sets` (and that no generated `sets` feature remains),
     SSE2+AVX2 x86-64 test coverage across the dedicated dual-set harnesses, and
     verify macOS/Linux/Windows toolchain pins match `snek-v0.3.0`'s
     `SHA256SUMS`.

## Hosts

- linux - refresh `mir/` records and run `just ci` and `just rattle-package`.
- macos - verify `aarch64-darwin` `snek-v0.3.0` toolchain and proving if shipped.

## Waiting

- kixel-ai/snek: release `snek-v0.3.0` (tracked in `kixel-ai/snek` `quest/m19/release-snek-v0-3-0.md`); verify with `gh release view snek-v0.3.0 -R kixel-ai/snek` showing all platform archives and `SHA256SUMS`

## Closes

- [#819](https://github.com/moq-dev/kodecs/issues/819)
- [#861](https://github.com/moq-dev/kodecs/issues/861)
- [#881](https://github.com/moq-dev/kodecs/issues/881)
- [#887](https://github.com/moq-dev/kodecs/issues/887)
- [#891](https://github.com/moq-dev/kodecs/issues/891)

## Related

- [#879](https://github.com/moq-dev/kodecs/issues/879) - fail-closed MIR freshness (`kixel-ai/snek#691`); close in the bump PR only if `snek-v0.3.0` ships it
- [kixel-ai/snek#629](https://github.com/kixel-ai/snek/issues/629) - borrowed `&T` views for `rattle/kodecs_h265/src/parser.rs` deduplication
- [kixel-ai/snek#675](https://github.com/kixel-ai/snek/pull/675) - private SIMD test overrides and removed `unexpected_cfgs` suppression
- [kixel-ai/snek#691](https://github.com/kixel-ai/snek/pull/691) - fail-closed MIR freshness checks
- [kixel-ai/snek#702](https://github.com/kixel-ai/snek/pull/702) - kebab-case `snek.toml` keys
- [kixel-ai/snek#705](https://github.com/kixel-ai/snek/pull/705) - `.rpkg.zst` schema v2
- [kixel-ai/snek#706](https://github.com/kixel-ai/snek/pull/706) - required `manifest` key in `[rattle.hosts.*]`
- [kixel-ai/snek#717](https://github.com/kixel-ai/snek/pull/717) - host-independent `mir/sources.sha256`
