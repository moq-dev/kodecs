# [S] Close ARM64 merge-queue x86-64/Android CI blind spots and harden just/invariants.py

## Goal

Keep `#946`'s fast `public-linux-arm64` merge queue while closing its x86-64
`--cfg mir2rs_test_sets` compile/SIMD blind spot, upgrade Android
`kodecs-mediacodec` cross-checking (`#978`) from `cargo check` to `cargo clippy`,
extend `.github/workflows/queue-build.yml`'s `canary` job to `public-linux-arm64`,
and fix the bugs and omissions found in `just/invariants.py` (`#985`).

Non-goals: reverting `#946` back to x86-64 for the whole merge queue; migrating
`snek` to multi-root `crates = [...]` (owned by
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md));
replacing `release-plz` (owned by
[snek-release-plan-shadow](/quest/m2/rattle-advanced-features/snek-release-plan-shadow.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Keep `public-linux-arm64` for `queue-build.yml` and close the x86-64
  `--cfg mir2rs_test_sets` blind spot, Android `cargo clippy` gap, and ARM64
  canary gap** (rejected: reverting `#946` to x86-64; leaving x86-64 SIMD
  checks Nightly-only).
- ✅ **Harden `just/invariants.py` (`#985`) bugs and missing locks in the same
  `m1` quest** (`ROOT_NO_MORE`, `SWALLOW`, `test_code()`, Miri sync, and
  `/proofs/**` packaging enforcement).

1. **Close x86-64 `--cfg mir2rs_test_sets` blind spot on ARM64 queue (`just/gate.just`)**:
   - On `public-linux-arm64`, `uname -m == x86_64` guards in
     `just/gate.just:375` (`h265_sse2`) and `just/gate.just:473`
     (`kodecs-aac-harness --test=reference`, `kodecs-h264-harness --test=sse2`,
     `kodecs-opus-harness --test=sse2`) skip both compiling and running x86-64
     SIMD test targets.
   - Add an x86-64 cross-compile/check (e.g. `cargo check --tests` /
     `cargo clippy --tests` with `RUSTFLAGS='--cfg mir2rs_test_sets'` for the
     x86-64 target, or a fast scoped x86-64 SIMD parity shard when Rattle SIMD
     crates change) so `sse2.rs`, `h265_sse2.rs`, and x86-64 AVX2/SSE2 generated
     code cannot bitrot in the ARM64 merge queue for 24h until Nightly.
   - `kodecs-opus-harness`'s `build.rs` compiles C libopus for the target even
     under `cargo check`, and the dev shells have no x86-64 cross C toolchain, so
     cover its `sse2` test with the x86-64 shard (or add that toolchain).
2. **Upgrade Android cross-check to `cargo clippy` & fix `queue-build.yml` canary**:
   - In `just/gate.just:272-276`, switch `kodecs-mediacodec`'s
     `aarch64-linux-android` cross-check from `cargo check` to `cargo clippy -- -D warnings`
     (currently Android code never runs `clippy` anywhere in CI). Fix any
     clippy warnings uncovered in `kodecs-mediacodec/src/android/`.
   - In `.github/workflows/queue-build.yml:16-39`, add `public-linux-arm64` /
     `azure-arm` support to `canary` so the actual merge-queue runners can be
     canaried.
3. **Fix bugs & close gaps in `just/invariants.py` (`#985`) and `just/rattle.py` (`#1021`)**:
   - Add `"kodecs-mpegts"` and `"kodecs-webrtc"` to `ROOT_NO_MORE`
     (`just/invariants.py:24`) so neither can silently weaken its existing
     `("", no_more)` root allowance.
   - Fix `SWALLOW` (`just/invariants.py:65-69`): stop false-positiving on
     propagated OOM (`let _ = v.try_push(x)?;` or `let _ = f(v.try_clone()?);`),
     and catch `.ok()`, `.unwrap_or(...)`, named `_foo` discards
     (`let _ignored = ...`), and `try_new`/`try_from_elem`/`error::push`/`error::extend`.
   - Fix `test_code()` (`just/invariants.py:155-159`): do not terminate a
     `#[cfg(test)]` item on `;` inside `[T; N]` array syntax before `{` (track
     `[...]`/`(...)` bracket depth, or scan past signature to `{`/`;`), and
     match `#[cfg(all(test, ...))]` in `CFG_TEST`.
   - Make `just/invariants.py` walk **transitive** Rattle `snek.toml` `deps`
     (matching `just/rattle.py:rattle_dependencies()`) when verifying
     `[tests.rattle-package.unit_inputs]` and `[tests.rattle].paths`, so crates
     like `kodecs-videotoolbox` depending on `kodecs_h264`/`kodecs_h265` (and
     transitively `rattle/rbsp`) stay mechanically covered.
   - Extend `miri_errors()` (`just/invariants.py:162-186`) to verify:
     - `just/gate.just:727-731`'s default `miri-crates` list stays in sync with
       `quest.toml`'s `[tests.miri-*]` gates, and
     - every `rattle/rbsp`-dependent Rattle crate includes `"rattle/rbsp/"` in
       its `[tests.miri-rattle-*].paths`.
   - Wire `--cfg mir2rs_test_sets` SSE2 parity tests for `kodecs-aec` and
     `kodecs-yuv` (both set `avx2 = true` in `snek.toml` yet have no SSE2
     forced-dispatch gate test in `just/gate.just`), and add a
     `just/invariants.py` check requiring every `avx2 = true` / `avx2 = "leaves"`
     Rattle crate to have an SSE2 parity test wired in `just/gate.just`.
   - Enforce crate packaging & license hygiene mechanically in
     `just/invariants.py`:
     - `"/proofs/**"` in `Cargo.toml` `package.include` whenever `{crate}/proofs/`
       exists on disk;
     - every publishable crate's declared SPDX license components match shipped
       `LICENSE*` files on disk, `package.include` (when set) includes
       `"/LICENSE*"` (or every `LICENSE*` file), `"/README.md"`, `"/CHANGELOG.md"`
       (if present), and `"/examples/**"` (if `examples/` exists), and
       `package.readme` / `keywords` / `categories` are declared.
   - Tighten `just/rattle.py` (`#1021`): enumerate **all** files under
     `src/generated/` (except `manifest.sha256`) in `verify_materialized()`
     (`just/rattle.py:346`) so stray non-`.rs` files cannot bypass verification,
     verify `root/snek.toml` against `mir/sources.sha256`, and glob nested
     `kodecs-*/**/snek.toml` in `just/rattle_test.py:218`.
   - Add unit tests in `just/invariants_test.py` and `just/rattle_test.py` for
     every new/fixed check (including `let _ = v.try_push(x)?;`, `.ok()`,
     `[u8; 4]` in `#[cfg(test)]`, `ROOT_NO_MORE`, Miri sync, transitive
     Rattle deps, SPDX/packaging, `avx2`→SSE2 parity, and stray files in
     `src/generated/`).
4. **Verification**:
   - Run `nix develop --command just lint`, `nix develop --command just ci`, and
     `just rattle-package kodecs-flv kodecs-rtsp kodecs-webrtc`.

## Hosts

- linux - run `just lint`, `just ci`, Android `clippy`, x86-64 `mir2rs_test_sets` check, and `just rattle-package`.
