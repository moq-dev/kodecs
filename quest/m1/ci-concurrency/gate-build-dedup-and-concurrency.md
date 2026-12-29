# [M] Deduplicate gate Cargo builds, serialize miri setup, and bound concurrency

## Goal

Eliminate the 3× redundant Cargo compilations and 3× C `libopus` builds inside
`just ci`, serialize the 5-way `cargo miri setup` race over the shared Miri
sysroot, coalesce serial `wasm32` checks in `just clippy`, and bound test
thread oversubscription on multi-agent hosts.

Non-goals: dropping any clippy feature combination, wasm32 target check,
symbol check, doctest, Miri suite, or parity test.

## Plan

Audit findings (2026-12-28 on `azure-arm`, 128 cores):

- **Triple compilation & triple C `libopus` builds per `just ci`**:
  Inspecting `debug/.fingerprint/kodecs-opus-*` and `debug/build/kodecs-opus-*`
  confirmed 3 separate builds of every workspace crate, 3× copies of generated
  `mir.rs` (1.35M lines / 54.6 MB in one target dir), and 3× C `libopus` builds
  in `kodecs-opus-harness`:
  1. `cargo doc` / `cargo clippy` (`debug = false` from `~/.cargo/config.toml`,
     `rustflags = []`).
  2. `swole test` (`debug = "line-tables-only"`, `build-override.debug = 0`,
     `rustflags = ["--remap-path-prefix=<worktree>=${workspace}"]`).
  3. `just doctest` (`just/gate.just:447`) and the `kodecs-h264` symbol check
     (`just/gate.just:394`), which pass `--config 'profile.dev.debug="line-tables-only"'`
     *without* `swole`'s `--remap-path-prefix` or `build-override.debug = 0`
     (contradicting the comments claiming they reuse `swole test`'s artifacts).
- **Unbounded CPU oversubscription & `miri` sysroot race**:
  - `just/gate.just:380` calls `swole test -- ...` without `--jobs` (defaulting
    to all 128 host cores while `mbx` sets `[scheduler] tests = false`).
  - `kodecs-opus-harness/tests/encode_random.rs:50` spawns
    `std::thread::available_parallelism()` (128 threads) inside a single test
    running inside a parallel `swole` batch. (Because `swole` strips
    `RUST_TEST_THREADS` and drops caller env vars like `QUEST_WORKERS`, env-var
    capping inside the test has no effect under `swole test`.)
  - Five parallel `quest.toml` `miri-*` tasks each call `just miri <crate>`,
    racing `cargo miri setup` (`just/gate.just:483`) over the shared Miri
    sysroot in the user cache (`cargo-miri` already uses its own `target/miri`
    subdirectory, separate from `clippy`/`test`/`doctest`).
- **Serial `just clippy` bottleneck**: `just/gate.just:269-294` runs 11
  separate sequential `cargo check --target wasm32-unknown-unknown` commands,
  and line 287 runs `./kodecs-aec-harness/parity.sh` (which executes 4 builds,
  3 of them `--release` without `--locked`, plus Node WASM execution) inside
  `just clippy` (guarded by `! command -v cygpath`).

### Implementation steps

1. **Eliminate duplicate builds in `just doctest` and `kodecs-h264` symbol check**:
   - Keep `cargo build -p kodecs-h264` in `just/gate.just:394` (do not rely on
     `swole test` having populated `target/`, since `swole` skips Cargo on
     cross-worktree cache replay), and pass `swole test`'s exact profile and
     flags (`--config 'profile.dev.debug="line-tables-only"'`,
     `--config 'profile.dev.build-override.debug=0'`, and
     `RUSTFLAGS="--remap-path-prefix=$PWD=\${workspace}"` matching `swole`).
   - Update `just doctest` (`just/gate.just:447`) to pass those exact same
     `swole test` profile, `build-override.debug=0`, and `--remap-path-prefix`
     flags so `cargo test --doc` reuses `swole test`'s compiled `.rlib`s and
     build scripts rather than compiling every workspace library a second time
     (matching `clippy`/`doc`'s check-only profile would not share compiled
     `.rlib`s).
   - Verify via `debug/.fingerprint/` and `debug/build/` that `swole test`,
     `just doctest`, and the `kodecs-h264` symbol check share one build-script
     execution and one `.rlib` per crate.
2. **Coalesce `just clippy` & move `parity.sh` to `test-sandboxed`**:
   - Batch the default-feature `wasm32-unknown-unknown` checks into a single
     `cargo check` invocation (and the two `+simd128` checks into a single
     invocation) across the selected crates.
   - Move `./kodecs-aec-harness/parity.sh` from `just clippy` into
     `just test-sandboxed` (gated on `kodecs-aec` **and** kept behind the
     existing non-Windows `! command -v cygpath` guard so the Windows Nightly
     does not run it) and pass `--locked` to all Cargo calls inside
     `kodecs-aec-harness/parity.sh`.
3. **Bound concurrency & serialize `cargo miri setup`**:
   - When `QUEST_WORKERS` is set, pass `--jobs "$QUEST_WORKERS"` to
     `swole test` in `just/gate.just` (keeping full host cores for interactive
     local runs where `QUEST_WORKERS` is unset).
   - Replace the inner `available_parallelism()` thread pool in
     `kodecs-opus-harness/tests/encode_random.rs` by sharding the 120 random
     cases across multiple independent `#[test]` functions so `swole test`
     schedules them directly within its worker budget.
   - Serialize concurrent `cargo miri setup` calls in `just/gate.just:483`
     using `flock` on a lockfile under `${XDG_CACHE_HOME:-$HOME/.cache}` (or
     a per-sysroot lock beside the Miri sysroot) so the 5 parallel `miri-*`
     tasks do not race sysroot creation while continuing to share compiled
     dependencies in `target/miri`.
4. **Verify**: inspect `debug/.fingerprint/` after a run to confirm `swole test`,
   `just doctest`, and `kodecs-h264` symbol check reuse the same build-script
   and `.rlib` unit hashes, confirm `kodecs-h264` symbol check still works in a
   fresh worktree when `swole test` replays from cache, and run `just ci`.

## Hosts

- linux - `swole test` sandbox and `miri` run on Linux

## Related

- [rattle-gate-and-packaging.md](/quest/m1/ci-concurrency/rattle-gate-and-packaging.md) - removes `rattle-package` from `phase = "fast"`
- [rattle-build-scripts.md](/quest/m1/ci-concurrency/rattle-build-scripts.md) - stops Rattle `build.rs` invalidations
