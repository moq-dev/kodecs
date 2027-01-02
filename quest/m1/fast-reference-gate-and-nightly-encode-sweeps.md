# [S] Make reference-h264 and reference-h265 sub-90s in gate and move heavy encode sweeps to nightly

## Goal

Cut `reference-h264` from **7.6m p50 / 14.1m p90 (22.5m max)** and
`reference-h265` from **4.2m p50 / 9.2m p90 (17.6m max)** — 31.3 CPU-h/wk with
only 1 failure in 97 runs over 30d — down to **<90 seconds** in `tier = "gate"`,
while preserving fast bit-exact oracle verification on every H.264/H.265 PR and
moving the heavy 194s multi-bitrate/multi-profile encoder sweeps and
third-party FFmpeg/OpenH264/x264 self-tests to `tier = "nightly"` (and
pre-release gating for `kodecs-h264`).

Non-goals: dropping H.265 ITU conformance (`h265_decode.rs`, 15s runtime) or
H.264 clip/differential/encoder-smoke bit-exact checks from `tier = "gate"`;
deleting `kodecs-h264-reference/tests/conformance.rs` (which `site/check.py`
reads to verify the site's OpenH264 conformance wall); or changing Nightly
benchmark targets.

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit implementing `kixel-ai/quest#3220`):

- ✅ **Keep fast oracle checks (`reference-h264` clips + differential + fast
  encoder smoke, and `reference-h265` ITU conformance + differential) in
  `tier = "gate"` at <90s by fixing `.#reference`'s 4 build/feature wastes, and
  move the heavy `tests/encode.rs` quality sweeps + third-party
  FFmpeg/OpenH264/x264 self-tests to `tier = "nightly"` (`reference-h264-heavy`,
  blocking `kodecs-h264` releases)** (rejected: moving all of `reference-h265`
  to Nightly, which would leave H.265 PRs with zero ITU conformance coverage on
  `main`; keeping the 194s multi-bitrate encode matrix and 150s uncached
  rebuild on every H.264 PR).

1. **Fix the 4 verified build/compute wastes in `just/gate.just` &
   `kodecs-h264-reference`**:
   - **Remove `--all-features --benches` from `reference-h264` `cargo test`**:
     `--all-features` enables `encode-bench` ("at 40 minutes a tree") and
     `h265-bench` in `kodecs-h264-reference/Cargo.toml`, forcing `reference-h264`
     to compile and execute one pass of `benches/decode.rs`, `benches/encode.rs`,
     and `benches/h265_decode.rs` on every H.264 PR! Keep a fast
     `--all-features` compile-only check (`cargo check --benches --all-features`)
     or clippy check without executing benches.
   - **Delete `cargo doc -p kodecs-h264-reference`** from both `reference-h264`
     and `reference-h265`: `kodecs-h264-reference` is `publish = false`
     internal test tooling, yet `cargo doc` burned ~90s compiling dependencies
     in `reference-h264`.
   - **Align `.#reference` builds with `just test-cargo` and fix `mbx` cache
     hits**: use `just test-cargo` (`profile.dev.debug="line-tables-only"`,
     `profile.dev.build-override.debug=0`, `clippy-driver` wrapper,
     `--remap-path-prefix`) inside `reference-h264` and `reference-h265`,
     investigating and fixing why `mbx` reported `0 hits, 0 misses` in
     `.#reference` (2m23s–2m34s cold `-O3` rebuilds of `kodecs-h264` and
     `kodecs-h265`!). Folding `clippy-driver` into `test-cargo` also eliminates
     the duplicate standalone `cargo clippy` invocation in both tasks.
   - **Split `kodecs-h264-reference` Cargo features (`h264`, `h265`) and flip
     both gate tasks to `cache = true`**: feature-gate the H.264 and H.265
     dependency/test targets (or keep `h264`/`h265` optional dependencies) so
     `reference-h264` never compiles `kodecs-h265` and `reference-h265` never
     compiles `kodecs-h264` (`kodecs-h264-harness` shared helpers stay cleanly
     decoupled), enabling `cache = true` on both `reference-h264` and
     `reference-h265` in `quest.toml`.
2. **Split `reference-h264` into fast `gate` vs heavy `nightly` sweeps**:
   - **`[tests.reference-h264]` (`tier = "gate"`, target <60–90s)**:
     - Runs `--lib`, `--test clips` (2s), `--test differential` (0.02s), and a
       fast `<20s` `--test encode_smoke` (or filtered smoke subset of `encode`:
       Constrained Baseline, Main, and High + IDR/reference marking on 1 short
       source decoded bit-for-bit by FFmpeg, OpenH264, and `kodecs-h264`).
     - Fetches only the manifests it reads (avoid full 500 MB raw-source fetch
       if smoke uses a single small source, or keep `inputs/h264-sources.txt`
       manifest-scoped).
   - **`[tests.reference-h264-heavy]` (`tier = "nightly"`, blocking
     `kodecs-h264` releases in `.github/workflows/release.yml`)**:
     - Runs full `tests/encode.rs` rate-control and multi-source quality sweeps
       (`kodecs`, `kodecs_main`, `kodecs_high`, `kodecs_rate`,
       `kodecs_variable_camera_quality_rises`,
       `kodecs_variable_and_constant_still_sources_preserve_quality`,
       `kodecs_variable_slides_rate_is_monotonic_and_deterministic`,
       `kodecs_many_references`, `kodecs_long_term_references`),
       `tests/conformance.rs` (kept intact because `site/check.py` reads
       `OPENH264_FAILS`), and third-party adapter checks.
     - Prune pure low-signal third-party tests in `tests/encode.rs` that only
       test x264/OpenH264 against themselves across every preset (`x264_baseline`
       / `x264_high` 3-preset matrix across all sources -> keep 1 representative
       source/preset per adapter to verify the FFI wrapper works without burning
       compute testing x264 itself).
     - Wire `reference-h264-heavy` into both the pre-merge `release_crates`
       check in `just ci` (so a `release-plz-*` PR bumping `kodecs-h264` fails
       before merging onto `main` rather than wedging `release_always = false`)
       and a `verify-reference` backstop in `.github/workflows/release.yml`
       (coordinating with
       [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)).
   - **`[tests.reference-h265]` (`tier = "gate"`, target <60s)**:
     - Keeps `--test h265_decode` (15s), `--test h265_differential` (0.00s),
       and x86-64 `--test h265_sse2`, benefiting from `test-cargo` + `mbx`
       hits + `cache = true` + no `cargo doc`.
3. **Verification**:
   - Measure before/after wall time and `mbx` hit rate on Linux for
     `just reference-h264` (target **<90s**), `just reference-h265` (target
     **<60s**), and `just reference-h264-heavy`.
   - Verify `quest test --tier gate --json` selects only `reference-h264` /
     `reference-h265` on codec diffs (with `cache = true` and sound input keys)
     and `quest test --tier nightly --all --json` includes
     `reference-h264-heavy`.
   - Verify `python site/check.py` still passes against `tests/conformance.rs`.
   - Run `nix develop --command just lint` and `nix develop --command just ci`.

## Hosts

- linux - run `.#reference` builds, measure `mbx` hit rates and wall times, and run `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - establishes the `tier = "nightly"` + scoped pre-release verification pattern in `release.yml`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into `just/reference.just`
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - adds x86-64 `h265_sse2` compile check on ARM64
