# [M] Close WASM/+simd128 parity gaps and gate binary size budgets and browser-lab tests in Nightly

## Goal

Compile-check every pure-Rust/Rattle crate for `wasm32-unknown-unknown` (and
every SIMD crate with `-C target-feature=+simd128`) in `just clippy`, execute
Node WebAssembly parity checks for `kodecs-h264`, `kodecs-opus`, and
`kodecs-yuv` in `just test` (matching `kodecs-aac` and `kodecs-aec`), turn
`scripts/bench-size.sh` into a checked Nightly size-budget gate that catches
`#822`/`#848`-class binary bloat automatically, and run `just demo-test` in
Nightly so Chromium WebCodecs pixel parity never rots silently.

Non-goals: replacing `mp4box` in `demo/` with `kodecs-mp4` (split out to
[demo-replace-mp4box-with-kodecs-mp4](/quest/m2/demo-replace-mp4box-with-kodecs-mp4.md));
blocking PRs on noisy host-dependent timing regressions (speed stays in `swole`
benchmarks; this gate enforces deterministic binary/WASM byte budgets).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Close all `wasm32` / `+simd128` compile and execution gaps in `just/gate.just`,
  gate deterministic native and `wasm32 +simd128` binary sizes in Nightly via
  `scripts/bench-size.sh`, and add `just demo-test` to Nightly (rejected:
  leaving 5 pure-Rust crates outside `wasm32` checks and leaving size/browser
  checks un-gated).

1. **Close `wasm32-unknown-unknown` and `+simd128` compile gaps (`just/gate.just:291-314`)**:
   - Delete the stale comment at `just/gate.just:291` referencing deleted
     `/quest/m2/dep-trim/srt-and-rtmp-deps.md` (already landed in PR `#622`).
   - Add `kodecs-yuv`, `kodecs-flv`, `kodecs-mpegts`, `kodecs-rtmp`, and
     `kodecs-srt` to the `wasm32-unknown-unknown` check list in
     `just/gate.just:296` (confirming any `std::time::Instant` calls in
     `kodecs-mpegts`/`kodecs-rtmp`/`kodecs-srt` compile cleanly on `wasm32`
     without calling `Instant::now()` in library code; fix any `wasm32`
     portability issue cleanly if one surfaces).
   - Add `kodecs-h264` (including `--no-default-features --features decode`)
     and `kodecs-yuv` to the `-C target-feature=+simd128` check list at
     `just/gate.just:299` so all 5 SIMD codecs are verified with `+simd128`.
   - Sync the supported platform lists in `README.md` and `llms.txt`.
2. **Execute WASM parity in `just test` for `kodecs-h264`, `kodecs-opus`, and `kodecs-yuv`**:
   - Mirror `kodecs-aac-harness/parity.sh` and `kodecs-aec-harness/parity.sh`
     (invoked from `just/gate.just:402-408` using Nix's `nodejs-slim` runtime)
     by adding lightweight `wasm32-unknown-unknown` parity runners executing
     both `--cfg mir2rs_scalar` and `-C target-feature=+simd128` builds in
     Node for:
     - `kodecs-h264-harness` (kernel + syntax + short decode/roundtrip parity),
     - `kodecs-opus-harness` (encode/decode/conceal parity against recorded
       vectors; reuse `kodecs-opus-harness/parity.sh` and its `wasm32`
       `build.rs`/`libloading` gating if
       [harness-opurs-baseline](/quest/m2/opus-perf-parity/harness-opurs-baseline.md)
       already added it, wiring it into `just/gate.just` here), and
     - `rattle/kodecs_yuv` (color conversion + scaler accuracy parity).
   - Wire each into `just/gate.just`'s `test-sandboxed` recipe when its crate
     is selected, keeping runtime fast (a few seconds each).
3. **Gate native and `wasm32 +simd128` binary sizes in Nightly**:
   - Measure fresh post-`#846` baselines across every row emitted by
     `scripts/bench-size.sh` (`h264-syntax`, `h264-decode`,
     `h264-decode-encode`, `opus-decode`, `opus-decode-encode`, `aac-decode`,
     `aac-decode-encode`, `aec-process`, plus all `*-simd128` WASM probes, and
     add `yuv-simd128` if missing).
   - Check in explicit ceiling budgets (e.g. `scripts/size-budgets.json`, with
     grounded ~10-15% headroom above the measured baseline and a comment noting
     when to refresh) and add a `--check-budgets` mode to `scripts/bench-size.sh`
     that builds the probes and fails loudly if any native `delta_over_empty` or
     WASM `opt`/`brotli` size exceeds its budget.
   - Replace the compile-only `scripts/bench-size.sh ... --check` step in
     `.github/workflows/nightly.yml:293` with the real size-budget check
     (using the `.#bench` / `wasm-opt` / `brotli` tools).
4. **Run `just demo-test` in Nightly**:
   - Add a `demo` job in `.github/workflows/nightly.yml` running
     `nix develop .#demo --command just demo-test` (headless Chromium WebCodecs
     pixel parity across all browser-lab tabs + WASM bundle build).
   - Ensure `flake.nix` / `quest.toml` `[repo].cache` caches `devShells.demo`
     if needed so Nightly runs stay fast.
5. **Verification**:
   - Run `nix develop --command just ci --all` (since `just/gate.just` triggers
     the full gate), `nix develop .#bench --command scripts/bench-size.sh .tmp/size.json --check-budgets`,
     and `nix develop .#demo --command just demo-test` on Linux.

## Hosts

- linux - run full `just ci --all`, Node WASM parity scripts, size-budget checks, and headless Chromium `just demo-test`.

## Related

- [harness-opurs-baseline](/quest/m2/opus-perf-parity/harness-opurs-baseline.md) - may create `kodecs-opus-harness/parity.sh` and `wasm32` harness gating first; reuse and wire into `just/gate.just` here
- [demo-replace-mp4box-with-kodecs-mp4](/quest/m2/demo-replace-mp4box-with-kodecs-mp4.md) - removes `mp4box` from the browser lab tested here
- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) - refreshes `BENCHMARKS.md` after H.264 Rattle Wave 3
