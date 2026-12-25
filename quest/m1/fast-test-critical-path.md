# [S] Eliminate debug-profile double compilation and tail serialization in just test

## Goal

Eliminate ~10–20 s of wasted tail time in every `just test` run with zero coverage loss by unifying `profile.dev.debug="line-tables-only"` across `swole test`, `cargo test --doc`, and the `kodecs-h264` symbol check (`cargo build --lib`), and overlapping host-only tests and doctests as parallel `quest.toml` gate tasks if verified not to serialize under `quest gate`.

## Plan

Empirical baseline (profiled on `azure-arm` via `quest gate` + `azure-x64` queue logs):
- `swole test` injects `profile.dev.debug="line-tables-only"`, while dotfiles' `cargo/config.toml` sets `[profile.dev] debug = false`. Immediately after `swole test`, `just test` runs `cargo test --doc` and `cargo test -p kodecs-h264 --test scope` without `line-tables-only`, forcing Cargo to recompile every changed crate under `debug=false` (**7.6–9.1 s** for doctests + **3.0–4.6 s** for the `nm` symbol check vs **0.09 s** when the `.rlib` matches), and runs `test-host` (1.9–4.5 s), `cargo test --doc` (5.2–16.6 s), and `nm` serially after `swole test`.
- `kodecs-opus-harness`'s `vectors.rs`, `encode_random.rs`, and `encode.rs` speedups are owned separately by [opus-harness-test-speed](/quest/m1/opus-harness-test-speed.md).

Implementation:

1. **Unify `profile.dev.debug` and speed up the `kodecs-h264` symbol check in `justfile`**:
   - Pass `--config 'profile.dev.debug="line-tables-only"'` to `cargo test --doc` (when outside Windows / wherever `swole test` runs) so doctests reuse the exact `.rlib`s compiled by `swole test` without recompiling changed crates.
   - Replace `cargo test -p kodecs-h264 --test scope --all-features --locked --no-run --message-format=json` with `cargo build -p kodecs-h264 --lib --all-features --locked --config 'profile.dev.debug="line-tables-only"' --message-format=json` to locate the already-built `libkodecs_h264.rlib` in ~80 ms instead of compiling/linking `scope` under `debug=false`.
2. **Overlap host tests and doctests as parallel `quest.toml` gate tasks (verify overlap first)**:
   - First measure under `quest test --tier gate --no-cache` whether split `test-host` and `doctest` tasks actually overlap `swole test`'s execution phase instead of serializing behind `quest gate` (an earlier CI audit observed `verify` waiting on `quest gate` behind `test`). If `quest gate` serializes them so the split saves no wall time, drop the `quest.toml` task split and keep step 1 alone.
   - If they do overlap, split `[tests.test]` in `quest.toml` into three parallel `tier = "gate"` `workspace = "cargo"` tasks:
     - `[tests.test]`: sandboxed crates (`exclude_units = ["kodecs-h264-reference", "kodecs-alsa", "kodecs-pipewire"]`), keeping `cpu_features = true`, `inputs = ["clippy.toml"]`, and `unit_inputs` for `kodecs-h264-harness` / `kodecs-opus-harness` (`inputs.txt`), plus the fast `kodecs-h264` `nm` check.
     - `[tests.test-host]`: `kodecs-alsa` and `kodecs-pipewire` only (excluding all other workspace members), running `swole test --no-sandbox --real-time --timeout 5m` on Linux and `cargo clippy` elsewhere, so they overlap `swole test`'s sandboxed run.
     - `[tests.doctest]`: `exclude_units = ["kodecs-h264-reference"]`, running `just doctest $QUEST_UNITS` with `--config 'profile.dev.debug="line-tables-only"'`. Because `swole test` releases Cargo's target-dir lock once compilation finishes (before running test binaries), `doctest` overlaps the test execution phase.
   - Keep `just test [crates...]` working as the user-facing recipe that runs sandboxed + host + doctest + `nm` cleanly (including on Windows).
3. **Validation**:
   - Run `nix develop --command just ci` and `quest check`, and measure warm `just test --no-cache` and single-crate changed `just ci` timings before/after via `quest gate` (verifying zero double compilation of changed crates in `doctest` and `nm`).

## Related

- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - if landed first, update `test` in `just/gate.just` and keep `inputs/*.txt` `unit_inputs` intact
- [Cut kodecs-opus-harness test CPU and critical-path wall time](/quest/m1/opus-harness-test-speed.md) - owns the `kodecs-opus-harness` `vectors`/`encode_random`/`encode` test speedups
- [Switch merge queue to diff-scoped runs and enable shared public task-cache reads](/quest/m1/diff-scoped-merge-queue.md) - compounds with these tail-latency cuts on the merge queue
