# [M] Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds

## Goal

Update `kodecs`'s pinned `snek` toolchain from `snek-v0.2.0` to
[`snek-v0.3.0`](https://github.com/kixel-ai/snek/releases/tag/snek-v0.3.0)
(`d365086ff`) in `snek.toml` and `nix/snek-v0.3.0.json` (which `flake.nix` and
the Windows Nightly workflow already read dynamically). Apply its breaking
changes in one pass: kebab-case `snek.toml` keys, `[rattle.hosts.*].manifest`,
`rpkg` schema v1 to v3, host-independent `mir/sources.sha256`, the `-text` and
output-folder rules of `kixel-ai/snek#691`, and private SIMD test overrides
(`kixel-ai/snek#675`). Delete the `mir2rs` workarounds that no longer build.

Non-goals: optional codegen and API cleanups (owned by
[adopt-snek-v0-3-0-codegen](/quest/m2/rattle-advanced-features/adopt-snek-v0-3-0-codegen.md));
full fail-closed freshness adoption (`#879`, owned by
[adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md));
or `crates = [...]` discovery, which `snek-v0.3.0` predates (owned by
[multi-root-snek-crates](/quest/m2/rattle-advanced-features/multi-root-snek-crates.md)).

## Plan

Decided 2026-12-30 (afk, `/quest-afk`):

- ✅ Keep `[rattle]` pinned in root `snek.toml` per `AGENTS.md`, and leave
  `#879` to
  [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)
  (rejected: dropping `[rattle]` for `snek`'s built-in pins).

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#980](https://github.com/moq-dev/kodecs/issues/980)):

- ✅ Bump now, and move the optional cleanups to their own quest, so that
  benchmarked codec changes don't hold up the toolchain (rejected: one larger
  bump; waiting for a release with `kixel-ai/snek#825` to prove only once, as
  none is scheduled and six issues wait on this pin).

1. **Bump the `snek` pin atomically**:
   - Rename `crates_dir` -> `crates-dir` (`snek.toml:1`) and `mir_url` ->
     `mir-url` (`snek.toml:3`), and update the comment at `just/rattle.py:196`
     (`crates_dir` -> `crates-dir`), for `kixel-ai/snek#702`'s strict
     kebab-case `snek-manifest` parser (`deny_unknown_fields`). Programmatic
     audit confirmed zero underscore keys in any of the 14 crate `snek.toml`
     files, and `flake.nix:66`, `.github/workflows/nightly.yml:702`, and
     `just/rattle.py` do not read `crates_dir` or `mir_url`.
   - Update `[upstream.snek]` in root `snek.toml` and replace
     `nix/snek-v0.2.0.json` with `nix/snek-v0.3.0.json` (holding all four
     platform `SHA256SUMS` entries; `flake.nix` and `.github/workflows/nightly.yml`
     already read the release tag and URL from `snek.toml` and hashes from
     `nix/<release-tag>.json` — do not duplicate hardcoded pins in those files).
   - Update `[rattle]` `commit` and copy `compiler`, `stdlib`, and the newly
     required `manifest` hash (`kixel-ai/snek#706`) for every proving host
     (`x86_64-linux`, `aarch64-linux`, and `aarch64-darwin`) from
     the exact `snek-v0.3.0` tag's `snek.toml` (keeping `[rattle]` pinned in
     root `snek.toml` per `AGENTS.md`). Note `kixel-ai/snek#706` also ignores
     `SNEK_RUNNER` (zero uses in `kodecs`), and `kixel-ai/snek#707` (`#893`, C
     FFI status/out-pointer ABI) does not apply because `kodecs` has zero
     `snek ffi` callers.
   - Run `just rattle-prove` unconditionally across all 14 Rattle crates on
     x86-64 or ARM64 Linux (not conditional on stdlib advancing) to refresh
     tracked `mir/` records for `kixel-ai/snek#717` (host-independent
     `mir/sources.sha256`, pruning `rattle/interpret` and
     `SNEK_INTERPRET_DIGEST` from crates without `interpreted`/`calls`/`shown`)
     and the `.rpkg.zst` schema, which goes straight from v1 to v3
     (`kixel-ai/snek#705`, `kixel-ai/snek#799`). PRs never upload MIR; `.github/workflows/release.yml` on
     `main` uploads and verifies the new v3 `.rpkg.zst` objects via
     `just mir upload` and `just mir verify`.
   - For `kixel-ai/snek#691`, add `rattle/** -text` to
     `.gitattributes`, copy `.gitattributes` into
     `just/rattle.py:workspace()` (`just/rattle.py:213-215`), and add
     `.gitattributes` to `paths` for `[tests.rattle]` and
     `[tests.rattle-package]` in `quest.toml:50-65` so `just rattle-prove`
     passes `git check-attr` and `.gitattributes` edits trigger the Rattle
     gates; full `just/rattle.py`, `Cargo.toml`, and `build.rs` freshness
     adoption is tracked in
     [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md).
   - `kixel-ai/snek#691` also makes `snek rs emit` refuse an `--out` folder
     holding files it does not own, and replace the whole folder. Three
     `build.rs` scripts write their own file into it, so their second build
     would fail: `kodecs-aac/build.rs:108` (`modules.rs`, where the folder is
     `OUT_DIR` itself), `kodecs-aec/build.rs:98` and `kodecs-opus/build.rs:73`
     (`private.rs`). Emit into `OUT_DIR/generated` and write these files beside
     it, as the other crates do. Check every other `build.rs` too, including
     `kodecs-rbsp-harness`, by rebuilding after touching an `.rt` file.
2. **Delete the workarounds that fail on `snek-v0.3.0`**:
   - Delete `restore_non_exhaustive` (`just/rattle.py:333`), its two callers,
     and its tests in `just/rattle_test.py`. It exits once `mir2rs` emits
     `#[non_exhaustive]` itself (`kixel-ai/snek#799`). Before deleting it,
     compare the set of attributed types in every generated `api.rs` under both
     pins: no intended attribute may go missing, and none may appear on an
     already published type without a breaking title.
   - Delete the manual `impl RefUnwindSafe for api::*` in `kodecs-rtmp`,
     `kodecs-mpegts`, `kodecs-h264`, `kodecs-h265`, `kodecs-opus`,
     `kodecs-mp4`, and `kodecs-rtsp` wherever `mir2rs` now emits it
     (`kixel-ai/snek#770`), since both together fail with `E0119`. Keep impls
     on handwritten types, and keep the auto-trait guards passing.
   - Update the `AGENTS.md` and `just/rattle.py` proving-host notes, since
     `aarch64-darwin` proves too.
3. **Keep SIMD test overrides private (`kixel-ai/snek#675`)**:
   - Declare `cargo::rustc-check-cfg=cfg(mir2rs_test_sets)` in every Rattle
     crate's `build.rs`, beside the `mir2rs_scalar` each declares, dropping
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
     `kodecs-h264/src/lib.rs` (`mod simd::choice`, which calls
     `crate::simd_runtime::allow_avx2(true)` under
     `any(test, fuzzing, feature = "internals")` as a workaround for
     `kixel-ai/snek#653`, closed by `kixel-ai/snek#675`): either remove the
     `simd_runtime`/`mod choice` workaround (`kodecs-h264/src/lib.rs`,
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
     `kodecs-rbsp-harness/src/test.rs:7,12`, `kodecs-yuv/src/test.rs:93-95`)
     functional under `cfg(test)`.
4. **Verification**:
   - Run `nix develop --command just ci`, `just rattle-package`,
     `cargo check --workspace --all-features`, `just demo-build`, `just bench`
     (spot-checking H.264/Opus/YUV SIMD), a negative consumer check verifying
     `allow_avx2` and `with_vectors` are unavailable without
     `--cfg mir2rs_test_sets` (and that no generated `sets` feature remains),
     SSE2+AVX2 x86-64 test coverage across the dedicated dual-set harnesses,
     explicit confirmation that no crate trips `kixel-ai/snek#705`'s stricter
     `needs_64bit` 32-bit guards (via the existing `wasm32-unknown-unknown`
     checks and WASM `parity` runs in `just/gate.just:307-319,474-488`, plus
     `snek`'s `test-32bit` where configured), exact `From`/`TryFrom`
     resolution, or callback refusals, and verify `snek status` /
     `just rattle-check` plus macOS/Linux/Windows toolchain pins match
     `snek-v0.3.0`'s `SHA256SUMS`.

## Hosts

- linux - refresh `mir/` records and run `just ci` and `just rattle-package`.
- macos - verify `aarch64-darwin` `snek-v0.3.0` toolchain and proving.

## Closes

- [#819](https://github.com/moq-dev/kodecs/issues/819)
- [#861](https://github.com/moq-dev/kodecs/issues/861)
- [#881](https://github.com/moq-dev/kodecs/issues/881)
- [#887](https://github.com/moq-dev/kodecs/issues/887)
- [#891](https://github.com/moq-dev/kodecs/issues/891)
- [#980](https://github.com/moq-dev/kodecs/issues/980)

## Related

- [adopt-snek-v0-3-0-codegen](/quest/m2/rattle-advanced-features/adopt-snek-v0-3-0-codegen.md) - optional codegen and API cleanups this pin allows
- [multi-root-snek-crates](/quest/m2/rattle-advanced-features/multi-root-snek-crates.md) - the next pin bump
- [kixel-ai/snek#675](https://github.com/kixel-ai/snek/pull/675) - private SIMD test overrides and removed `unexpected_cfgs` suppression
- [kixel-ai/snek#702](https://github.com/kixel-ai/snek/pull/702) - unified strict kebab-case `snek.toml` manifest parsing
- [kixel-ai/snek#705](https://github.com/kixel-ai/snek/pull/705) - `rpkg` schema v2 (superseded by v3), exact `From`/`TryFrom`, callback refusals, and `needs_64bit` 32-bit guards
- [kixel-ai/snek#706](https://github.com/kixel-ai/snek/pull/706) - required `[rattle.hosts.*].manifest` stdlib hash and `SNEK_RUNNER` removal
- [kixel-ai/snek#717](https://github.com/kixel-ai/snek/pull/717) - host-independent `mir/sources.sha256` schema
- [kixel-ai/snek#691](https://github.com/kixel-ai/snek/pull/691) - fail-closed MIR freshness checks
- [kixel-ai/snek#799](https://github.com/kixel-ai/snek/pull/799) - `rpkg` schema v3, which keeps `#[non_exhaustive]`
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - owns `#879`: full `build.rs`, `Cargo.toml`, and `manifest.sha256` adoption
