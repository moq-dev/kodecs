# [M] Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds

## Goal

Update `kodecs`'s pinned `snek` toolchain from `snek-v0.2.0` to the published
`snek-v0.3.0` (`d365086ff`) in root `snek.toml` and `nix/snek-v0.3.0.json`
(which `flake.nix` and the Windows Nightly workflow read dynamically), fix the
Windows Nightly workflow to unpack `snek-x86_64-windows.zip`, apply
`snek-v0.3.0`'s breaking manifest, freshness, and MIR schema updates
(kebab-case `snek.toml` keys, `[rattle.hosts.*].manifest`, `rpkg` schema v3,
host-independent `mir/sources.sha256`, `.gitattributes` `rattle/** -text`),
re-prove all 14 Rattle crates, adopt per-function AVX2 + SSSE3/SSE4.1 lowering,
uniform SIMD shifts, borrowed safe-boundary ergonomics, macOS ARM64 proving,
and private SIMD test overrides (`kixel-ai/snek#675`), and delete the `mir2rs`
workarounds `snek-v0.3.0` retires (`restore_non_exhaustive`, manual
`api::*`/`engine::*` `RefUnwindSafe` impls, `kodecs-yuv` shift shim, crate-wide
H.264 AVX2, `kodecs-h265` duplicate helpers, and public SIMD test overrides).

Non-goals: full fail-closed freshness adoption (`#879`, owned by
[adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md));
skipping `snek-v0.3.0` to wait for `snek-v0.4.0` or migrating to multi-root
`crates = [...]` (`#988`, owned by
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md));
or rewriting `just/rattle.py` gate concurrency.

## Plan

Decided 2026-12-30 (afk, `/quest-afk`):

- ✅ Keep `[rattle]` pinned in root `snek.toml` per `AGENTS.md`, and leave
  `#879` to
  [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md)
  (rejected: dropping `[rattle]` for `snek`'s built-in pins; folding `#879` in
  here).

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#980](https://github.com/moq-dev/kodecs/issues/980)):

- ✅ Fold `#980` into this quest, clear the satisfied `## Waiting` section now
  that `snek-v0.3.0` (`d365086ff`) is published with all 8 platform assets and
  `SHA256SUMS`, pin exact `snek-v0.3.0` release and host hashes, fix Windows
  Nightly `.zip` extraction, and promote every confirmed `snek-v0.3.0` cleanup
  (`rpkg` schema v3, `.gitattributes`, `restore_non_exhaustive` removal,
  colliding manual `RefUnwindSafe` removal, `kodecs-h265/src/parser.rs` dedup,
  and `aarch64-darwin` proving notes) from conditional to mandatory (rejected:
  closing `#980` as a duplicate before the bump lands; skipping `snek-v0.3.0`
  to wait for unreleased `snek-v0.4.0`; folding `#879`
  `adopt-fail-closed-mir-freshness.md` into this already-large `[M]` bump).

1. **Bump the `snek` pin atomically and satisfy `snek-v0.3.0` freshness/Windows requirements**:
   - Rename `crates_dir` -> `crates-dir` (`snek.toml:1`) and `mir_url` ->
     `mir-url` (`snek.toml:3`), and update the comment at `just/rattle.py:263`
     (`crates_dir` -> `crates-dir`), for `kixel-ai/snek#702`'s strict
     kebab-case `snek-manifest` parser (`deny_unknown_fields`). Programmatic
     audit confirmed zero underscore keys in any of the 14 crate `snek.toml`
     files, zero `.axioms` files in `kodecs` (`kixel-ai/snek#752` needs no
     migration), and `flake.nix:68-89`, `.github/workflows/nightly.yml:799-811`,
     and `just/rattle.py` do not read `crates_dir` or `mir_url` (`flake.lock`
     does not pin `snek`).
   - Update `[upstream.snek]` in root `snek.toml`: change `url` from
     `https://github.com/kixel-ai/rattle2` to
     `https://github.com/kixel-ai/snek`, pin
     `"snek-v0.3.0" = "d365086ff6a24bdb2ec04ad92686643d0d7663aa"`, and update
     the matching `https://github.com/kixel-ai/rattle2` release URL in
     `kodecs-rtmp/build.rs:73` to `https://github.com/kixel-ai/snek`.
   - Replace `nix/snek-v0.2.0.json` with `nix/snek-v0.3.0.json` holding all
     four `SHA256SUMS` entries from `snek-v0.3.0` (`flake.nix:68-89` and
     `.github/workflows/nightly.yml:799-811` read the tag/URL from `snek.toml`
     and hashes from `nix/<tag>.json`):
     - `x86_64-linux`: `eccbce8b7040e0699750a79975c0df183d973e8201882f5bde508887f5c99d79` (`snek-x86_64-linux.tar.gz`)
     - `aarch64-linux`: `027546fdab338a213f7caad7d26491b9ac547e9fcb42a8c64d00f9b6cbf2afdc` (`snek-aarch64-linux.tar.gz`)
     - `aarch64-darwin`: `0ceb1282523beeb8fb7bd65e7f1053184b9f3bf3b796692b4e65958567280a6b` (`snek-aarch64-darwin.tar.gz`)
     - `x86_64-windows`: `72f7c69327d17a8fc084f0a8a035f479f33ca8da4690305fc43f59d7c7329dd9` (`snek-x86_64-windows.zip`)
   - **Windows Nightly archive fix (`.github/workflows/nightly.yml:799-811`)**:
     update lines 807-810 from `snek-x86_64-windows.tar.gz` + `tar xzf` to
     `snek-x86_64-windows.zip` + `unzip -q` (using the `bsdtar` `unzip` shim
     provisioned at `.github/workflows/nightly.yml:773-793`), keeping the
     `sha256sum -c` check against `nix/<tag>.json`.
   - Update `[rattle]` `commit = "02de178b9799f273b1f11f84d6f565fd8d326263"`
     and `[rattle.hosts.{x86_64-linux,aarch64-linux,aarch64-darwin}]` with
     `compiler`, `stdlib`, and the newly required `manifest` hash
     (`kixel-ai/snek#706`) from `snek-v0.3.0`'s `snek.toml` (keeping `[rattle]`
     pinned in root `snek.toml` per `AGENTS.md`; `SNEK_RUNNER` has zero uses in
     `kodecs`, and `kixel-ai/snek#707` C FFI ABI does not apply because
     `kodecs` has zero `snek ffi` callers):
     - `x86_64-linux`: `compiler = "25a3940b57e9a25d235044d48c39a8138f59a3fd089693214806438998d8fd64"`, `stdlib = "852cb01cb44b8a28d4e028cf26ba80158e66c068c591477698773abb26357c47"`, `manifest = "67989e68802f9173360e779e05470f325068b1f197ec52fb2c105436a2189dba"`
     - `aarch64-linux`: `compiler = "3778dbb6ce548530f7918a315d531272d29c4626d535b08f36b1de11710a922b"`, `stdlib = "d5165d15127082d4987f7ff7b9d4bf0522b19e433ab374f5a9f2a775275934e2"`, `manifest = "a56ef5ba9ce7d4b990083d47763a0b14ba6d1194167bb60c4a7575f6f1f46b3d"`
     - `aarch64-darwin`: `compiler = "33302ba6e5e811150b1213bc8830bfbdab4272d8a60b0a5e83bae7ee85c99d2e"`, `stdlib = "f70e16e14543c7eaecbe1d9083fe3d97486298483a8b37b1b5b20d59b6f67a3e"`, `manifest = "bfd932625486dd5a2bd805d3dff35d189e3f5af7c531eea1557bf532d5790f75"`
   - **Nightly benchmark baseline guard (`.github/workflows/nightly.yml:448-452`)**:
     drop the previous Nightly benchmark `base` when `[upstream.snek]`'s pinned
     tag differs between `$base` and `HEAD` (matching the existing `swole`
     protocol-change guard), because `just bench <base>` (`just/nightly.just:111`,
     `.github/workflows/nightly.yml:638`) runs one Nix shell over both trees and
     `snek-v0.3.0` rejects pre-bump `crates_dir` in the base worktree. Without
     this guard, Nightly benchmarks fail every night after landing and the
     baseline never advances.
   - **Mandatory `.gitattributes`, `just/rattle.py:workspace()`, and `quest.toml`
     updates** (`kixel-ai/snek#691` shipped in `snek-v0.3.0`): add
     `rattle/** -text` to root `.gitattributes` (after `* text=auto eol=lf`),
     copy `.gitattributes` into `just/rattle.py:workspace()`
     (`just/rattle.py:282`, beside
     `reflink_copy(Path("snek.toml"), root / "snek.toml")`), and add
     `.gitattributes` to `paths` for `[tests.rattle]` (`quest.toml:48-61`) and
     `inputs` for `[tests.rattle-package]` (`quest.toml:75`) so
     `just rattle-prove` passes `git check-attr` and `.gitattributes` edits
     trigger both Rattle gates. Full `just/rattle.py`, `Cargo.toml`, and
     `build.rs` freshness adoption remains in
     [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md).
   - Run `just rattle-prove` unconditionally across all 14 Rattle crates on
     x86-64 or ARM64 Linux (never `snek prove --write --upload` from a PR) to
     refresh tracked `mir/` records for `kixel-ai/snek#717` (host-independent
     `mir/sources.sha256`, pruning `rattle/interpret` and
     `SNEK_INTERPRET_DIGEST` from crates without `interpreted`/`calls`/`shown`)
     and `kixel-ai/snek#705` + `kixel-ai/snek#799` (`.rpkg.zst` **schema v3**,
     carrying `#[non_exhaustive]` metadata; `mir2rs` refuses v1). Protected
     `main` `.github/workflows/release.yml:64-109` uploads and verifies the new
     v3 `.rpkg.zst` objects via `just mir upload` and `just mir verify`.
2. **Delete obsolete `mir2rs` workarounds retired by `snek-v0.3.0`**:
   - **`kodecs-yuv/src/color.rt:86-96`** (`lower` & `stack`): delete the
     `u16x16 -> u32x8` bitcast-shift-mask workaround now that uniform SIMD
     shifts lower to scalar runtime calls (`kixel-ai/snek` `2b6f03a385`), and
     verify native + `wasm32 +simd128` speed and accuracy tests.
   - **Per-function AVX2 + SSSE3/SSE4.1 lowering (`kixel-ai/snek` `a42d37caae`)**:
     configure `avx2-roots` (kebab-case per `kixel-ai/snek#702`) in
     `kodecs-h264/snek.toml` so `mir2rs` clones only SIMD kernels instead of
     duplicating CABAC/CAVLC/syntax parsing, and ratchet
     `scripts/size-budgets.json` back down across both `x86_64` and `aarch64`
     (reversing `#899`'s +19%/+16.5% `x86_64` ceiling bump once sizes drop).
     Also verify `kodecs-aac`, `kodecs-aec`, `kodecs-yuv`, and `rattle/rbsp`
     SIMD parity tests and binary sizes improve without regressions, and
     re-evaluate per-function AVX2 on `kodecs-opus`'s four lane-vectorized
     kernels (reverted from crate-wide `avx2 = true` by
     [#848](https://github.com/moq-dev/kodecs/pull/848), whose
     `## Validation` records the size and `celt-10ms` baselines, isolating any
     forced-dispatch test in its own test binary rather than `--lib`). Record
     before/after speed comparisons in PR `## Validation` for the `avx2-roots` /
     `kodecs-yuv` / `kodecs-opus` codec hot-path changes per `AGENTS.md` —
     because `just bench origin/main` runs a single Nix shell whose
     `snek-v0.3.0` rejects `origin/main`'s `crates_dir`, benchmark
     `origin/main` in `origin/main`'s own Nix shell (`snek-v0.2.0`) and the
     bump branch in the new Nix shell (`snek-v0.3.0`) on the same host (or
     compare their `--report` JSON outputs).
   - **Mandatory deletion of `restore_non_exhaustive`
     ([kixel-ai/snek#799](https://github.com/kixel-ai/snek/pull/799), closes
     [kixel-ai/snek#783](https://github.com/kixel-ai/snek/issues/783))**:
     delete `restore_non_exhaustive` at `just/rattle.py:333-361` (plus its call
     sites at `just/rattle.py:389,544` and unit test `RestoreNonExhaustive` at
     `just/rattle_test.py:116-148`), gated on evidence-driven parity: diff
     generated `api.rs` across all 4 crates / 10 `#[non_exhaustive]`
     declarations (`kodecs-h264` [5], `kodecs-h265` [1], `kodecs-rtsp` [1],
     `kodecs-webrtc` [3]), confirm no unintended `#[non_exhaustive]` attributes
     appear on already-published `kodecs-h264` APIs, and pass `just semver` and
     `just rattle-package`.
   - **Mandatory `kodecs-h265/src/parser.rs:438-491` deduplication
     ([kixel-ai/snek#639](https://github.com/kixel-ai/snek/pull/639), closes
     [kixel-ai/snek#629](https://github.com/kixel-ai/snek/issues/629), plus
     borrowed arrays/`NonZero`/`Range` `97052c7cf2`)**: delete the manually
     duplicated Rust helpers (`Sps::visible_rectangle`, `Sps::max_dpb_size`,
     and `Pps::scaling_lists` at `kodecs-h265/src/parser.rs:438-458,479-491`,
     which already exist in `kodecs-h265/src/sps.rt:771,781` and
     `kodecs-h265/src/pps.rt:445`) now that `&self` methods on `Vec`-containing
     `Value` structs cross the `mir2rs` boundary directly, and add
     `SpsMetadata::visible_rectangle(&self)` to `kodecs-h265/src/sps.rt:818`
     and re-prove before deleting `kodecs-h265/src/parser.rs:460-477` so
     `kodecs-h265/src/tests.rs:508,641` and downstream callers keep compiling.
   - **Mandatory removal of colliding manual `impl RefUnwindSafe`
     ([kixel-ai/snek#712](https://github.com/kixel-ai/snek/pull/712), closes
     [kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699))**:
     delete the colliding manual `impl std::panic::RefUnwindSafe` impls on
     opaque `mir2rs` `api::*` / `engine::*` handles across
     `kodecs-h264/src/lib.rs:183-189`, `kodecs-mp4/src/lib.rs:42-46`,
     `kodecs-mpegts/src/lib.rs:61-66`, `kodecs-opus/src/lib.rs:31-32`,
     `kodecs-rtmp/src/lib.rs:49-56`, and `kodecs-rtsp/src/lib.rs:18-19`
     (`E0119` against generated impls), keeping every crate's `RefUnwindSafe`
     test assertions required by `just/invariants.py:345-348`.
   - **Mandatory `aarch64-darwin` proving-host note updates**: update
     `AGENTS.md`, `README.md:181`, `just/rattle.just:3,7`,
     `just/rattle.py:591-598`, `kodecs-h265/README.md:68`, and
     `kodecs-rtmp/build.rs:77` proving-host notes to reflect that
     `aarch64-darwin` proving shipped in `snek-v0.3.0`.
3. **Keep SIMD test overrides private (`kixel-ai/snek#675`)**:
   - Declare `cargo::rustc-check-cfg=cfg(mir2rs_test_sets)` in every Rattle
     crate's `build.rs`, beside the `mir2rs_scalar` each declares, dropping
     stale `unexpected_cfgs` suppressions where no longer needed. Keep per-crate
     `build.rs` declarations so standalone crates.io tarballs build
     warning-free, and add them to `Cargo.toml:79` if workspace harnesses
     inspect the cfgs directly.
   - Gate `kodecs-aac::internals::allow_avx2` (`kodecs-aac/src/lib.rs:54-60`),
     `kodecs-h264`'s `vectors` / `internals::{Vectors, with_vectors}`
     (`kodecs-h264/src/decode/mc.rs:11-15`,
     `kodecs-h264/src/decode/mc/vectors.rs:5,20-48`,
     `kodecs-h264/src/internals.rs:16`), and `kodecs-h265`'s
     `Vectors` / `each_vectors` (`kodecs-h265/src/decode/mc.rs:11-48`,
     `kodecs-h265/src/internals.rs:3`) behind `mir2rs_test_sets` (plus `test`
     for in-crate unit tests such as `kodecs-h264` and
     `kodecs-h265/src/decode/mc/test.rs:5,67`). Also update
     `kodecs-h264/src/lib.rs:192-215` (`mod simd::choice`, which calls
     `crate::simd_runtime::allow_avx2(true)` under
     `any(test, fuzzing, feature = "internals")` as a workaround for
     `kixel-ai/snek#653`, closed by `kixel-ai/snek#675`): either remove the
     `simd_runtime`/`mod choice` workaround (`kodecs-h264/src/lib.rs:192-215`,
     `kodecs-h264/build.rs:77`, `kodecs-h264/src/decode/mc/tests.rs:5-10`) so
     `kodecs-h264/src/decode/mc/vectors.rs:5` calls `crate::simd::allow_avx2`
     directly, or gate `mod choice` on `any(test, mir2rs_test_sets)`. Ensure
     ordinary `--all-features` builds and `demo/wasm`
     (`demo/wasm/Cargo.toml:15`, which enables `kodecs-h264/internals`) never
     expose `allow_avx2`, `with_vectors`, or `each_vectors`.
   - Pass `--cfg mir2rs_test_sets` only to the dedicated dual-set
     test/parity/fuzz invocations (or split SSE2/AVX2 runs); remember
     `just/gate.just:440-443` runs
     `swole test -- ... --tests --examples --all-features --locked` without
     `--cfg mir2rs_test_sets`, so external harness targets must compile cleanly
     without it and run dual-set coverage via dedicated invocations in
     `just/gate.just:444-463` and `just reference`:
     - `kodecs-h264-harness/tests/sse2.rs:5,12` (gate on `mir2rs_test_sets` and
       invoke `--package=kodecs-h264-harness --test sse2` with
       `--cfg mir2rs_test_sets` on x86-64 in `just/gate.just`, or run a
       separate non-AVX2 build)
     - `kodecs-h264-reference/tests/h265_sse2.rs:8,14` (gate on
       `mir2rs_test_sets` and invoke `--package=kodecs-h264-reference --test h265_sse2`
       with `--cfg mir2rs_test_sets` on x86-64 in `just reference`, so H.265
       SSE2 conformance retains its override while ordinary `--all-features`
       builds compile cleanly)
     - `kodecs-aac-harness/parity.sh:4-7`
       (`kodecs-aac-harness/examples/parity.rs:4,139,141`, invoked from
       `just/gate.just:445-447`; keep wasm32 builds at
       `kodecs-aac-harness/parity.sh:6-7` building without `allow_avx2`)
     - `kodecs-aac-harness/tests/reference.rs:77,239` (gate the `allow_avx2`
       override path behind `mir2rs_test_sets`, wire a dedicated
       `--cfg mir2rs_test_sets` run in `just/gate.just`, and serialize the two
       `allow_avx2`-mutating tests in `reference.rs` so they cannot race on the
       process-wide switch)
     - `just/fuzz.just:72-84` (inject `--cfg mir2rs_test_sets` into `RUSTFLAGS`
       only when `$target == kernels || $target == h265_kernels`, so
       `.github/workflows/fuzz.yml:127-134` inherits it for both `Fuzz` and
       `Minimize corpus`) for `kodecs-h264/fuzz/fuzz_targets/kernels.rs:5,103`
       and `kodecs-h265/fuzz/fuzz_targets/h265_kernels.rs:5,103` (gating
       `each_vectors` in `kodecs-h264/src/decode/mc/fuzz.rs:3,50` and
       `kodecs-h265/src/fuzz.rs:69-70,103` on `any(test, mir2rs_test_sets)` so
       the other `kodecs-h264` and `kodecs-h265` fuzz targets still build under
       `--cfg fuzzing` without `--cfg mir2rs_test_sets`)
   - Align `kodecs-rbsp-harness/src/test.rs:16` from
     `not(target_feature = "avx2")` to
     `not(all(target_feature = "avx2", target_feature = "fma"))` to match
     `kixel-ai/snek#675`'s tightened dispatch cfg.
   - Keep in-crate `#[cfg(test)]` `allow_avx2` callers (`kodecs-h264`,
     `kodecs-aec/src/test.rs:69-74`,
     `kodecs-rbsp-harness/src/test.rs:7,12`, `kodecs-yuv/src/test.rs:18-20`)
     functional under `cfg(test)`.
4. **Verification**:
   - Run `nix develop --command just ci`, `just rattle-package`, `just semver`,
     `cargo check --workspace --all-features`, and `just demo-build`.
   - Record before/after speed comparisons in PR `## Validation` for the
     `avx2-roots` / `kodecs-yuv` / `kodecs-opus` codec hot-path changes per
     `AGENTS.md` (benchmarking `origin/main` in `origin/main`'s Nix shell and
     the bump branch in the new Nix shell so `snek-v0.3.0` does not reject
     `origin/main`'s `crates_dir`, and verifying Nightly's `[upstream.snek]`
     baseline-drop check at `.github/workflows/nightly.yml:448-452`).
   - Diff generated `api.rs` across all 4 crates / 10 `#[non_exhaustive]`
     declarations (`kodecs-h264`, `kodecs-h265`, `kodecs-rtsp`,
     `kodecs-webrtc`), confirming parity and no unintended `#[non_exhaustive]`
     attributes on already-published `kodecs-h264` APIs.
   - Run a negative consumer check verifying `allow_avx2`, `with_vectors`, and
     `kodecs_h265::internals::each_vectors` are unavailable without
     `--cfg mir2rs_test_sets` (and that no generated `sets` feature remains),
     SSE2+AVX2 x86-64 test coverage across the dedicated dual-set harnesses,
     explicit confirmation that no crate trips `kixel-ai/snek#705`'s stricter
     `needs_64bit` 32-bit guards (via the existing `wasm32-unknown-unknown`
     checks and WASM `parity` runs in `just/gate.just:317-330,489-505`, plus
     `snek`'s `test-32bit` where configured), exact `From`/`TryFrom`
     resolution, or callback refusals, and verify `snek status` /
     `just rattle-check` plus macOS/Linux/Windows toolchain pins match
     `snek-v0.3.0`'s `SHA256SUMS` (and Windows Nightly extracts
     `snek-x86_64-windows.zip`).

## Hosts

- linux - refresh `mir/` records and run `just ci`, `just rattle-package`, `just semver`, and before/after benchmarks.
- macos - verify `aarch64-darwin` `snek-v0.3.0` toolchain and proving.

## Closes

- [#819](https://github.com/moq-dev/kodecs/issues/819)
- [#861](https://github.com/moq-dev/kodecs/issues/861)
- [#881](https://github.com/moq-dev/kodecs/issues/881)
- [#887](https://github.com/moq-dev/kodecs/issues/887)
- [#891](https://github.com/moq-dev/kodecs/issues/891)
- [#980](https://github.com/moq-dev/kodecs/issues/980)

## Related

- [kixel-ai/snek#629](https://github.com/kixel-ai/snek/issues/629) - borrowed `&T` views for `kodecs-h265/src/parser.rs` deduplication (closed by [kixel-ai/snek#639](https://github.com/kixel-ai/snek/pull/639) in `snek-v0.3.0`)
- [kixel-ai/snek#675](https://github.com/kixel-ai/snek/pull/675) - private SIMD test overrides and removed `unexpected_cfgs` suppression
- [kixel-ai/snek#691](https://github.com/kixel-ai/snek/pull/691) - fail-closed MIR freshness checks (in `snek-v0.3.0`)
- [kixel-ai/snek#699](https://github.com/kixel-ai/snek/issues/699) - automatic `RefUnwindSafe` on opaque `mir2rs` handles (closed by [kixel-ai/snek#712](https://github.com/kixel-ai/snek/pull/712) in `snek-v0.3.0`)
- [kixel-ai/snek#702](https://github.com/kixel-ai/snek/pull/702) - unified strict kebab-case `snek.toml` manifest parsing
- [kixel-ai/snek#705](https://github.com/kixel-ai/snek/pull/705) - `rpkg` schema v2, exact `From`/`TryFrom`, callback refusals, and `needs_64bit` 32-bit guards
- [kixel-ai/snek#706](https://github.com/kixel-ai/snek/pull/706) - required `[rattle.hosts.*].manifest` stdlib hash and `SNEK_RUNNER` removal
- [kixel-ai/snek#717](https://github.com/kixel-ai/snek/pull/717) - host-independent `mir/sources.sha256` schema
- [kixel-ai/snek#783](https://github.com/kixel-ai/snek/issues/783) - preserve `#[non_exhaustive]` in `mir2rs` (closed by [kixel-ai/snek#799](https://github.com/kixel-ai/snek/pull/799) in `snek-v0.3.0` with `rpkg` schema v3)
- [adopt-fail-closed-mir-freshness](/quest/m2/rattle-advanced-features/adopt-fail-closed-mir-freshness.md) - owns `#879`: full `build.rs`, `Cargo.toml`, and `manifest.sha256` adoption on top of `snek-v0.3.0`
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - owns `#988`: follow-on `snek-v0.4.0` pin bump and multi-root `crates = [...]` migration
