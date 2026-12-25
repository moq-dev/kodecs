# [S] Cut Nightly Rust benchmark runtime 4x via lazy Opus references and C-reference filtering

## Goal

Cut Nightly `Rust benchmarks` timed work from ~107 min (8 shards) to ~26 min (2–3 shards, ~4x faster) by making `kodecs-opus-harness`'s `Spec::reference()` initialize streams lazily per spec instead of encoding all 17 specs in every `swole bench` replica process, excluding unchanging external C references (`openh264`, `ffmpeg`, `libopus-*`) from Nightly paired `base` vs `head` runs unless reference build definitions changed (keeping local `just bench` full comparisons intact), and raising `bench-plan`'s per-shard case cap now that each case is cheaper.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` CI speedup audit):

- ✅ Fix `Spec::reference()` eager 17-spec encoding and exclude external C references (`openh264`, `ffmpeg`, `libopus-*`) in Nightly `bench-plan` unless external-reference inputs/build definitions changed, keeping local `just bench` unchanged (rejected: keeping external C references in every Nightly as an A/A host-noise canary).

Empirical baseline (Nightly run `51308499687` + `azure-arm` local profiling):
- `opus::decode` (72 cases) consumed **59.6 min (55.8%)** of the 106.8 min benchmark suite (~57 s/case) because `Spec::reference()` (`kodecs-opus-harness/src/stream.rs`) encodes all 17 `SPECS` (including 6ch/8ch surround) in a single `OnceLock<Vec<Stream>>` on first call per process; `swole bench` spawns 4 fresh replica processes × 2 trees per case. Locally on `azure-arm`, a single-stream `decode` test (`simd_libopus_is_close_not_exact`) took 3.78 s solely for that eager encoding.
- After fixing `Spec::reference()` (~106.8 min → ~51 min), unchanging external C references (`openh264` 11.0 min / 46 cases, `ffmpeg` 7.7 min / 46 cases, and `libopus-1.6.1`/`libopus-1.6.1-simd` / 72 cases) still consume ~22.5 min/night (~45% of remaining bench time) comparing identical C binaries across `base` and `head`.
- Filtering out those ~164 cases leaves ~277 of 441 cases totaling ~26 min of timed work; `bench-plan`'s existing 64-case cap (`(length + 63) / 64 | floor`) would still split 277 cases into 5 shards unless raised alongside the speedup.

Implementation:

1. **Per-spec lazy initialization in `kodecs-opus-harness/src/stream.rs`**:
   - Replace `static STREAMS: OnceLock<Vec<Stream>>` in `Spec::reference()` with `[const { OnceLock::new() }; SPECS.len()]`, looking up the index via `SPECS.iter().position(|spec| spec == self)` and initializing only that single `Stream` on first demand.
   - Verify `tests/decode.rs`, `tests/decode_edges.rs`, `tests/i16.rs`, and `benches/opus.rs` stay bit-for-bit identical and time one single-spec `opus::decode` bench case (e.g. `celt-fb`) before/after via `quest gate`.
2. **Filter unchanging external C references and adjust shard cap in `.github/workflows/nightly.yml`'s `bench-plan`**:
   - In `bench-plan`'s `Split benchmarks into shards` step, check whether `BENCH_BASE` is empty (single-tree baseline) or whether `git diff --name-only "$BENCH_BASE" HEAD -- flake.nix flake.lock inputs.txt kodecs-opus-harness/build.rs` is non-empty.
   - When comparing paired trees with none of those files changed, filter out `::openh264\[`, `::ffmpeg\[`, and `\[libopus-` lines from `$RUNNER_TEMP/benchmarks.txt` before sharding (leaving `kodecs` / `kodecs_packets` / `kodecs-opus` and all other Rust crate benchmarks intact, and keeping `just bench` local runs unfiltered).
   - Raise the shard-size divisor in `nightly.yml`'s `Split benchmarks into shards` jq expression from `64` (`(($all | length) + 63) / 64 | floor`) to `140` (`(($all | length) + 139) / 140 | floor`, turning ~277 filtered cases into 2 shards of ~13 min timed work each, or ~441 unfiltered cases into 4 shards of ~13 min each — well inside the 60-minute hosted timeout while cutting per-shard VM setup overhead).
   - Confirm `bench-report` continues to verify that every benchmark in the planned `matrix` was timed and produces a valid report.
3. **Validation**:
   - Run `nix develop --command just ci`, `actionlint`, and `zizmor --offline .github`.
   - Measure `swole list` filtered vs unfiltered counts (~441 → ~277) and resulting shard count (`8` → `2` filtered, `4` unfiltered), and time one `opus::decode` case via `quest gate` before/after to verify the `Spec::reference()` speedup.

## Related

- [Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget](/quest/m0/nightly-ci-reliability-and-budget.md) - also edits `nightly.yml`'s `bench-plan` (gates benches on codec changes)
- [Fail Nightly on benchmark regressions](/quest/m2/bench-gate.md) - Nightly benchmark failure gating
- [Move pure-Rust H.264 benchmarks out of kodecs-h264-reference](/quest/m2/kodecs-h264-pure-bench-and-profile.md) - complementary benchmark separation
