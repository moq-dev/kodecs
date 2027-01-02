# [S] Split reference gate by codec, deduplicate parity builds, and tune dev opt-levels

## Goal

Cut redundant compilation and test CPU across `reference` (1,029 CPU-s avg /
1,875 CPU-s p90, 6.86 CPU-h), `test` (526 CPU-s avg / 1,038 CPU-s p90, 12.84
CPU-h), and 1,566 weekly `cargo test` runs (16.7 CPU-h) with **zero coverage reduction** —
preserving all blocking checks from the 2026-12-29 `merge-queue-reference-gate`
and `wasm-simd-and-size-gates` decisions (retiring only Nightly's duplicate
`Reference decoders` job because `Full Linux gate` runs the exact same suites
uncached on the same runner) — by splitting `[tests.reference]` into disjoint H.264 vs H.265 `tier = "gate"` suites, deduplicating redundant native
builds in `parity.sh`, isolating `wasm32` parity into its own cached `tier =
"gate"` task at `opt-level = 2`, eliminating Nightly's duplicate full-reference
run, and tuning `[profile.dev.package]` `opt-level` by measured compile+test
CPU.

Non-goals: moving H.264 `clips`/`encode`, `h265_sse2`, or WASM parity out of
`tier = "gate"` (all stay blocking in `tier = "gate"` per the 2026-12-29
`merge-queue-reference-gate.md` and `wasm-simd-and-size-gates.md` decisions);
removing native `--cfg mir2rs_test_sets` SSE2 replay for AAC; or weakening
`ci-and-invariants-hardening`'s Android `clippy` or ARM64 queue x86-64 `mir2rs_test_sets` checks.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` CPU-first CI audit):

- ✅ **Split `[tests.reference]` into `[tests.reference-h264]` and
  `[tests.reference-h265]` while keeping each codec's full suite (including
  `clips`, `encode`, and `h265_sse2`) in `tier = "gate"`** (rejected: running
  both H.264 and H.265 reference suites together on every single-codec PR;
  moving `clips`/`encode`/`h265_sse2` to Nightly without a maintainer decision
  superseding `merge-queue-reference-gate.md`).
- ✅ **Drop only the redundant native builds in `parity.sh` (keeping one
  `--cfg mir2rs_test_sets` native AAC parity run) and split `wasm32` parity
  into a dedicated cached `tier = "gate"` task at `opt-level = 2`** (rejected:
  dropping AAC's `--cfg mir2rs_test_sets` native run, which alone replays AAC
  interpreter cases under SSE2; moving WASM parity out of `tier = "gate"`
  without superseding `wasm-simd-and-size-gates.md`; rebuilding `wasm32` with
  full `--release` LLVM `-O3` inside `test-sandboxed` on every unrelated test
  edit).

1. **Split `[tests.reference]` into H.264 and H.265 `tier = "gate"` tasks
   (`quest.toml`, `just/gate.just`, `.github/workflows/nightly.yml`)**:
   - **`[tests.reference-h264]`** (`tier = "gate"`, `os = ["linux"]`,
     `dev_shell = "reference"`, `cpu_features = true`): triggers on
     `kodecs-h264/`, `kodecs-h264-harness/`, `kodecs-h264-reference/`,
     `rattle/rbsp/`, and `inputs/h264-*.txt`; fetches only H.264 inputs and
     runs `clippy` + `doc` + `--lib --examples --benches --test conformance
     --test clips --test differential --test encode` (retaining `src/openh264.rs`,
     `src/lineup.rs`, `examples/compression.rs`, and `benches/decode.rs`
     coverage while skipping H.265 decode/differential/SSE2).
   - **`[tests.reference-h265]`** (`tier = "gate"`, `os = ["linux"]`,
     `dev_shell = "reference"`, `cpu_features = true`): triggers on
     `kodecs-h265/`, `kodecs-h264-reference/`, `rattle/rbsp/`, and
     `inputs/h265-conformance.txt`; fetches only H.265 inputs and runs
     `clippy` + `doc` + `--test h265_decode --test h265_differential`, plus
     `RUSTFLAGS="--cfg mir2rs_test_sets -D warnings" cargo test -p
     kodecs-h264-reference --test h265_sse2 --locked` on `x86_64`.
   - Keep `just reference` as a convenience recipe calling both H.264 and H.265
     reference checks.
   - Eliminate the duplicate Nightly reference run (explicitly superseding the
     non-goal in `195dd52b^:quest/m1/merge-queue-reference-gate.md` that kept a
     separate `Nightly / Reference decoders` job alongside `Full Linux gate`):
     `Nightly / Full Linux gate` runs `just ci --all --no-cache --no-phases`
     uncached on the exact same `public-async` runner labels and executes both
     `reference-h264` and `reference-h265` in full, so retiring the duplicate
     `Nightly / Reference decoders` job keeps 100% equivalent daily backstop
     coverage without running the reference suite twice (~1.54 runner-h/wk).
2. **Deduplicate native `parity.sh` runs and isolate cached `wasm32` parity
   (`just/gate.just:435-499`, `kodecs-{aac,aec,opus}-harness/parity.sh`,
   `quest.toml`)**:
   - In `just test-sandboxed`:
     - For `kodecs-aec` and `kodecs-opus`: drop the redundant native debug +
       native `--release` runs from `parity.sh` when called from
       `test-sandboxed` (`swole test` already builds and runs `--example
       parity` at `[profile.dev.package]` optimization; keep `parity.sh`
       working standalone for manual runs or accept `--wasm-only`).
     - For `kodecs-aac`: **keep one native `--cfg mir2rs_test_sets` parity
       run** (required so x86-64 AVX2 hosts still replay AAC interpreter cases
       under SSE2, which `swole test` does not build with `mir2rs_test_sets`),
       dropping only the duplicate second (`debug` vs `--release`) native build.
   - Move the 2× `wasm32` parity builds (`--cfg mir2rs_scalar` and
     `-C target-feature=+simd128` for `aac`, `aec`, `h264`, `h265`, `mp4`,
     `opus`, `webrtc`, `yuv`) out of `test-sandboxed` into a dedicated **`[tests.wasm-parity]`**
     task (`tier = "gate"`, `workspace = "cargo"`, `cache = true`, no
     `cpu_features = true` since WASM runs in Node's portable VM!), compiling
     with `CARGO_PROFILE_RELEASE_OPT_LEVEL=2` / `CARGO_PROFILE_RELEASE_LTO=false`
     (or a dedicated `[profile.wasm-parity]` inheriting `release` with
     `opt-level = 2`, `lto = false`) so WASM parity compiles faster, caches
     across host CPU feature sets, and runs in parallel with `test` instead of
     blocking inner-loop `just test` runs.
3. **Measure and tune `[profile.dev.package]` `opt-level` (`Cargo.toml:91-115`)**:
   - Benchmark total compile CPU + test-execution CPU at `opt-level = 2` vs `3`
     (and `1` for protocol crates `kodecs-rtmp`, `kodecs-rtsp`, `kodecs-mp4`,
     `kodecs-nvenc`, `kodecs-mpegts`, `kodecs-srt`) on editable workspace
     crates (`Cargo.toml:91-115`), keeping `opt-level = 3` on stable external
     dependency crates (`klaw`, `opurs`, `rawzip`, `zlib-rs`) and any codec
     where `-O3` test-runtime savings outweigh compile CPU cost.
   - Record exact before/after compile + test CPU-seconds for each adjusted
     crate in PR `## Validation`.
4. **Verification**:
   - Verify `quest test --tier gate --json` on synthetic `kodecs-h264/` vs
     `kodecs-h265/` diffs selects only the matching `reference-h264` or
     `reference-h265` task.
   - Record before/after CPU-seconds for `reference-h264`, `reference-h265`,
     `just test-sandboxed`, `wasm-parity`, and any adjusted
     `[profile.dev.package]` crates.
   - Confirm AAC native `--cfg mir2rs_test_sets` parity still runs on x86-64
     and `wasm-parity` runs both `--cfg mir2rs_scalar` and `+simd128` in Node.
   - Run `nix develop --command just ci`.

## Hosts

- linux - benchmark compile+test CPU deltas and run `reference-h264`, `reference-h265`, `just test`, `wasm-parity`, and `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves zero-failure `miri-rattle-*` and `rattle-package` to `tier = "nightly"`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into per-domain modules
- [bump-swole-v0-5-0](/quest/m1/bump-swole-v0-5-0.md) - coordinates `swole` test/bench harness upgrades
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - upgrades Android check to `clippy` and adds ARM64 queue x86-64 `mir2rs_test_sets` check
