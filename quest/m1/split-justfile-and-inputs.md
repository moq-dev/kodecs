# [M] Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically

## Goal

Eliminate recurring cross-PR merge conflicts and unnecessary cache/fixture churn by splitting monolithic `justfile` via `just` `import` (narrowing `quest.toml`'s `invalidate_all` to gate recipes alone), splitting `inputs.txt` into per-domain manifests under `inputs/`, gating `just test <crates>` input fetches so unrelated crates never touch the 1.6 GB H.264/Opus fixture cache, replacing `just miri`'s hardcoded `kodecs-nvenc` leaky test list with a naming convention, and replacing `.github/workflows/fuzz.yml`'s static 27-target matrix with dynamic target discovery.

Non-goals: splitting `.github/workflows/nightly.yml` or `flake.nix` shells (tracked separately in [Split Nightly workflow and flake.nix devShells](/quest/m2/split-nightly-and-flake-shells.md) after `m0` Nightly fixes land), or changing `just test`'s debug-profile/parallelism behavior ([Eliminate debug-profile double compilation and tail serialization in just test](/quest/m1/fast-test-critical-path.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` audit):

- ✅ Split `justfile` via native `just` `import` (`just 1.59.0`) into `just/{gate,hw,nightly,fuzz}.just`, split `inputs.txt` into `inputs/{opus,h264-conformance,h264-clips,h264-sources}.txt` (keeping historical `BENCH_BASE` fallback to `inputs.txt`), gate `just test <crates>` input fetches on actual fixture consumers, switch `just miri`'s `kodecs-nvenc` leaky list to a naming filter, and move `.github/workflows/fuzz.yml` to dynamic target discovery (rejected: keeping monolithic `justfile` and `inputs.txt`; dropping `inputs.txt` historical fallback, which would break `just bench <older-commit>` and Nightly `bench-plan`).

Root causes:

1. `justfile` (628 lines) is listed in `quest.toml:23` (`invalidate_all = ["justfile"]`), so editing any hardware, nightly, or fuzz recipe collides across PRs and invalidates every `gate` task cache entry.
2. `justfile:217` (`test *crates: fetch-tests`) unconditionally runs `fetch-tests` (hashing/staging all 99 ITU H.264 conformance archives + Opus vectors) even for `just test kodecs-rtmp` or `just test kodecs-srt`.
3. `inputs.txt` (144 entries: 99 `h264-*`, 40 `clip-*`, 3 `source-*`, 1 `libopus-*`, 1 `opus-*`) is embedded wholesale by both `kodecs-opus-harness/build.rs:24` and `kodecs-h264-harness/src/inputs.rs:17` and listed in `quest.toml:53-54,81,95-96`, so adding an H.264 benchmark clip invalidates `kodecs-opus-harness`'s C `libopus` build and conformance test cache.
4. `justfile:327-334` hardcodes 3 `kodecs-nvenc` test names in `leaky=(...)` for `just miri`, and `.github/workflows/fuzz.yml:25-53` + `justfile:137-143` hardcode all 27 fuzz target names, colliding whenever any crate adds or renames a target.

Implementation:

1. **Split `justfile` via `just` `import` and narrow `invalidate_all`**:
   - Keep root `justfile` as a thin entry point (`export RUST_BACKTRACE := "1"`, `default:`, and `import 'just/gate.just'`, `import 'just/hw.just'`, `import 'just/nightly.just'`, `import 'just/fuzz.just'`).
   - Group recipes by domain:
     - `just/gate.just`: `fetch`, `fetch-builds`, `fetch-tests`, `check`, `quest-check`, `lint`, `clippy`, `clippy-reference`, `test`, `verify`, `ci`, `fix`.
     - `just/hw.just`: `v4l2`, `nvidia`, `vaapi`, `interop`, `pipewire-1_0`.
     - `just/nightly.just`: `fetch-decoders`, `fetch-bench`, `reference`, `compression`, `miri`, `sanitize`, `semver`, `bench`, `release`.
     - `just/fuzz.just`: `fuzz`.
   - Update `quest.toml:23` to `invalidate_all = ["justfile", "just/gate.just"]` so edits to `just/hw.just`, `just/nightly.just`, or `just/fuzz.just` do not invalidate `quest test --tier gate` caches.
   - Replace `miri`'s hardcoded `leaky=(...)` array (`justfile:327-334`) with a naming convention in `kodecs-nvenc` (e.g., grouping intentional-leak retirement tests under `encode::test::leaky::` or a `leaks_` filter), skipping that filter on the default Miri pass and running it under `-Zmiri-ignore-leaks` while failing loud if the leaky filter matches zero tests.
2. **Split `inputs.txt` into `inputs/` and gate `just test <crates>` fetches**:
   - Split `inputs.txt` into:
     - `inputs/opus.txt` (`libopus-*`, `opus-testvectors`)
     - `inputs/h264-conformance.txt` (`h264-*`)
     - `inputs/h264-clips.txt` (`clip-*`)
     - `inputs/h264-sources.txt` (`source-*`)
   - Update `kodecs-opus-harness/build.rs:24` to read `../inputs/opus.txt` only; update `kodecs-h264-harness/src/inputs.rs:17` to embed `../../inputs/h264-conformance.txt`, `../../inputs/h264-clips.txt`, and `../../inputs/h264-sources.txt`; update `quest.toml:53-54,81,95-96` (`unit_inputs` pointing `kodecs-opus-harness` solely to `["inputs/opus.txt"]` so H.264 clip/conformance updates never invalidate `kodecs-opus-harness`'s C `libopus` build or tests, and pointing `kodecs-h264-harness` to `["inputs/h264-conformance.txt", "inputs/h264-clips.txt", "inputs/h264-sources.txt"]` matching everything `src/inputs.rs` embeds via `include_str!`).
   - Update `fetch` / `fetch-builds` / `fetch-tests` / `fetch-decoders` / `fetch-bench` in `just/gate.just` & `just/nightly.just`, `.github/inputs-cache.sh`, `kodecs-h264-harness/clips/upload.sh`, and harness READMEs/comments. **Keep historical baseline fallback**: in `fetch-bench`, `bench`, and `.github/inputs-cache.sh`, when reading a historical `$base` commit, check `$base:inputs/` first and fall back to `$base:inputs.txt` so `just bench <pre-split-commit>` and Nightly `bench-plan` keep working across the transition (and update any `inputs.txt` path filter in `.github/workflows/nightly.yml` to `inputs/` if `m0/nightly-*` has already landed).
   - Remove the unconditional `: fetch-tests` / `: fetch-builds` prerequisites from `test *crates:` and `clippy *crates:` (`just/gate.just`) and fetch/stage inside those recipes only for crates that read inputs:
     - `clippy *crates:` fetches `inputs/opus.txt` only when `$crates` is empty or includes `kodecs-opus-harness`.
     - `test *crates:` collects the needed manifests (`inputs/opus.txt` for `kodecs-opus-harness`; `inputs/h264-conformance.txt` for `kodecs-h264-harness`, `kodecs-vaapi`, and `kodecs-nvenc`; both when `$crates` is empty) and **concatenates all selected manifests into a single `just fetch - stage` call**. Because `just fetch <manifest> stage` prunes any `.inputs/<sha256>` entry not in the manifest passed to it (`justfile:70-74`), compute the `.inputs/` pruning keep-set against the **union of all stageable manifests** (`inputs/opus.txt` + `inputs/h264-conformance.txt`) — never pruning one domain's staged inputs when fetching only the other (preventing `just test` with no args or concurrent single-crate runs from deleting each other's staged directories).
     - Unrelated crates (`kodecs-rtmp`, `kodecs-srt`, `kodecs-mpegts`, `kodecs-h264`, `kodecs-h265`, `kodecs-opus`, `kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`) skip `fetch` completely.
     - Keep `just fetch-tests` and `just fetch-builds` working as before for Windows Nightly and standalone callers.
3. **Dynamic fuzz target discovery in `.github/workflows/fuzz.yml`**:
   - Add a lightweight `discover` job (`ubuntu-24.04-arm`, no Nix needed) that discovers `kodecs-*/fuzz/fuzz_targets/*.rs`, fails if empty or if two crates share a target basename, and outputs `matrix` JSON consumed by `fuzz` (`needs: discover`, `matrix: ${{ fromJSON(needs.discover.outputs.matrix) }}`), preserving `kernels` x86_64 routing and any `opus_encode` / weekly-minimization rules already on `main`.
   - Update `just lint` (`just/gate.just`, formerly `justfile:137-143`): replace the static `grep` against `fuzz.yml` with a check that all `kodecs-*/fuzz/fuzz_targets/*.rs` basenames are unique across crates (preventing `just fuzz <target>` ambiguity) and that `fuzz.yml` references the `discover` job output.
4. **Verification**:
   - Verify `just --list` exposes every recipe cleanly, `just test kodecs-rtmp` runs with zero input fetches, `nix develop --command just ci` passes, `bash .github/inputs-cache.sh key '^source-' HEAD` works on both `HEAD` and a pre-split commit, and `actionlint` + `zizmor --offline .github` pass with zero warnings.

## Related

- [Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell](/quest/m1/verus-direct-invocation.md) - also edits `justfile` `verify` recipe and `quest.toml`
- [Speed up Miri 6.5x and gate FFI crate changes on path-scoped Miri in quest.toml](/quest/m1/ffi-miri-gate.md) - also edits `justfile` `miri` recipe and `quest.toml`
- [Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) - registers intentional-leak `kodecs-nvenc` Miri tests
- [Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check](/quest/m1/dev-shell-verus-and-platforms.md) - also edits `justfile` `sanitize` and `clippy` recipes
- [Speed up Nightly Windows and Reference decoders jobs 3x](/quest/m1/nightly-windows-and-reference-speed.md) - also edits `justfile` `test` and `reference` recipes
- [Eliminate debug-profile double compilation and tail serialization in just test](/quest/m1/fast-test-critical-path.md) - also edits `justfile` / `quest.toml` `test` recipes
- [Switch merge queue to diff-scoped runs and enable shared public task-cache reads](/quest/m1/diff-scoped-merge-queue.md) - also audits `quest.toml` `inputs` and `invalidate_all`
- [Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget](/quest/m0/nightly-ci-reliability-and-budget.md) - also edits `.github/workflows/fuzz.yml` and `.github/workflows/nightly.yml`
- [Split Nightly workflow and flake.nix devShells](/quest/m2/split-nightly-and-flake-shells.md) - follow-up splitting `nightly.yml` and `flake.nix` shells
