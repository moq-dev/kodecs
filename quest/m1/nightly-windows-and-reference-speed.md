# [S] Speed up Nightly Windows and Reference decoders jobs 3x

## Goal

Cut Nightly `Windows` from ~18.2 min to ~5–6 min (-68%, saving 2x-billed Windows hosted minutes) and Nightly `Reference decoders` from ~4.8–6.8 min to ~1.6–2.2 min (-67%) with zero coverage loss by fixing Windows's MSVC `debug=2` `mbx` memory-reservation stall, running Windows tests with `cargo-nextest`, guarding `kodecs-h264-reference`'s benches from executing during `cargo test --all-targets`, parallelizing `tests/clips.rs`, and collapsing `just reference` into one `nix develop .#reference` invocation.

## Plan

Empirical baseline (Nightly runs `51606926129` and `51358893285`):
- **Nightly `Windows`** (1,090 s / 18.2 min on `windows-latest`): compiled with MSVC `debug=2`, uploading **958.3 MiB** and triggering `mbx[warning]: waiting (2m00s) for compiler capacity ... requesting 1 cores and 7299103000 memory bytes` on the 16 GiB VM (6 min 18 s compile), then ran every test binary serially (5 min 0 s).
- **Nightly `Reference decoders`** (288 s on `public-async`, p50 409 s across runs): spent **160.3 s (56%)** executing `benches/decode.rs` (58.2 s) and `benches/encode.rs` (102.1 s) during `cargo test --all-targets` because neither binary has the 5-line `SWOLE_LIST`/`SWOLE_BENCH`/`--bench` guard that `kodecs-opus-harness/benches/opus.rs` already uses; `tests/clips.rs` spent another 25.7 s decoding 40 captures serially on 1 of 64 cores; and `just reference` invoked `nix develop .#reference` 3 separate times.

Implementation:

1. **Fix `Nightly / Windows` compile bloat and serial test execution**:
   - In `.github/workflows/nightly.yml`'s `windows` job: set `env: { CARGO_PROFILE_DEV_DEBUG: line-tables-only, CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG: "0" }` (matching Linux `swole test` and eliminating multi-hundred-MiB PDBs and 7.3 GB `mbx` memory reservations).
   - Add a pinned `cargo-nextest@<version>` entry to the existing `taiki-e/install-action` tool list in `nightly.yml`'s `windows` job.
   - In `justfile`'s `test` recipe Windows (`cygpath`) branch: invoke `cargo nextest run "${packages[@]}" --all-targets --all-features --locked` when `cargo-nextest` is on `PATH` (falling back to `cargo test` for local Windows setups without it; `cargo test --doc` still runs afterward).
2. **Guard `kodecs-h264-reference` benches and parallelize `tests/clips.rs`**:
   - In `kodecs-h264-reference/benches/decode.rs` and `kodecs-h264-reference/benches/encode.rs`: add the exact `SWOLE_LIST` / `SWOLE_BENCH` / `--bench` guard from `kodecs-opus-harness/benches/opus.rs:195-201` in `main()` so `cargo test --all-targets` still compiles and links both benches without running every benchmark case during `just reference`.
   - In `kodecs-h264-reference/tests/clips.rs`: parallelize `captures()` (FFmpeg decoding of all 40 captures) and `check_all()` (OpenH264 and `kodecs-h264` checks) via `std::thread::scope`.
   - In `justfile`'s `reference` recipe: run `cargo clippy`, `cargo doc`, and `cargo test` inside a single `nix develop .#reference --command bash -euo pipefail -c ...` invocation.
3. **Validation**:
   - Run `actionlint`, `zizmor --offline .github`, `nix develop --command just ci`, and measure `just reference` before/after via `quest gate` (also verifying `just bench -- -p kodecs-h264-reference --list` or `swole list` still discovers all `kodecs-h264-reference` benchmarks).
   - Verify `just test` on `windows` host if reachable (or note Windows CI verification gap in PR `## Validation`).

## Related

- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - if landed first, update `test` in `just/gate.just` and `reference` in `just/nightly.just`
- [Cut kodecs-opus-harness test CPU and critical-path wall time](/quest/m1/opus-harness-test-speed.md) - parallelizing `encode_random` and `encode` further cuts Windows test time
