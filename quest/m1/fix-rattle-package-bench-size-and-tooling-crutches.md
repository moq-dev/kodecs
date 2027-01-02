# [S] Fix rattle-package cold rebuilds, bench-size duplication, miri-mediafoundation trigger, and macOS fuzz stalls

## Goal

Eliminate four concrete CI/tooling crutches by fixing their underlying root
causes instead of hiding them behind tier demotions, disabled caches, or
silenced crash output:
1. Make `just rattle-package` (`just/rattle.py:189-191, 420-529`) fast at the
   source instead of burning 8.3 CPU-h/wk on serial cold `-O3` rebuilds with
   `MBX_DISABLE=1`.
2. Stop `scripts/bench-size.sh:26-80` from spawning 8 separate Cargo workspaces
   that each recompile shared workspace dependencies from scratch.
3. Fix the missed `miri-mediafoundation` over-trigger in `quest.toml:195-201`
   (listing `kodecs-h264/`, `kodecs-h265/`, `rattle/rbsp/` in `inputs` so every
   codec PR triggers `miri-mediafoundation`).
4. Fix the 10-minute-per-function `atos` symbolizer stall in `just fuzz` on
   macOS (`#1013`) by providing `llvm-symbolizer` in the `.#fuzz` shell so
   crash stack traces stay readable without `-print_funcs=0` workarounds.

Non-goals: reversing the maintainer decision in
[async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)
(making `rattle-package` fast cuts Nightly and Release burn immediately and
lets the maintainer re-evaluate tier placement later with measured numbers);
modifying `kodecs-vaapi` Miri shards (owned by
[cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md));
or retiring `just/rattle.py` staging before `snek-v0.4.0` (owned by
[bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md)).

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` root-causes & physics-limits audit):

- ✅ **Fix `rattle-package`, `bench-size.sh`, `miri-mediafoundation`, and macOS
  `just fuzz` at their root causes in one `m1` `[S]` quest while leaving
  `async-gate-tiers-miri-rattle-package.md`'s maintainer tier pick intact**
  (rejected: leaving `just/rattle.py`'s cold `-O3` + `MBX_DISABLE=1` rebuild
  unfixed because Nightly hides its cost; silencing macOS fuzz output with
  `-print_funcs=0` instead of fixing symbolization via `llvm-symbolizer`).

1. **Fix `just/rattle.py` `rattle-package` cold serial rebuilds (`just/rattle.py:189-191, 420-529`)**:
   - Decouple the MIR-cache isolation (`XDG_CACHE_HOME=temp/cache`) from `mbx`
     (pass a dedicated `MBX_CACHE_DIR` or preserve the host `mbx` cache safely
     while keeping `snek` blocked on `PATH` and `XDG_CACHE_HOME` empty) so
     offline package verification stops throwing away every compiled rlib with
     `MBX_DISABLE=1`.
   - Parallelize per-crate materialization and offline verification across
     crates honoring `QUEST_WORKERS` (preserving deterministic failure
     reporting).
   - Measure before/after wall time and total CPU-seconds for
     `just rattle-package` across all publishable Rattle crates. Because
     `verify_materialized` already checks byte-for-byte SHA-256 identity with
     the workspace MIR that `just test` tested, evaluate whether running
     `cargo check --all-targets --offline` + `cargo test --doc --offline` (plus
     a lightweight offline build-script smoke test) is strictly cleaner than
     re-executing all 13 heavy codec unit suites from scratch; **only** drop
     the copied per-package `[profile.dev.package]` `opt-level = 3` overrides
     in `siblings.toml` (`just/rattle.py:456-470`) if full heavy codec unit
     suites stop running there (keeping them whenever full tests run so H.264,
     Opus, and MPEG-TS suites never regress to unoptimized `-O0`).
2. **Eliminate 8× redundant workspace compilation in `scripts/bench-size.sh:26-80`**:
   - Replace spawning up to 8 standalone temporary Cargo workspaces (each with
     its own `target/` rebuilding `kodecs-*` and transitive deps from scratch)
     with a shared workspace/target-dir layout per target triple + profile
     (`native` release-strip vs `wasm32` `opt-level=z` scalar vs `+simd128`)
     where shared dependencies compile once and each probe binary links
     cleanly. Verify identical stripped/WASM probe sizes within noise and
     record before/after CPU-seconds and wall time.
3. **Fix `miri-mediafoundation` over-trigger in `quest.toml:195-201`**:
   - Remove `kodecs-h264/`, `kodecs-h265/`, and `rattle/rbsp/` from
     `[tests.miri-mediafoundation].inputs` (matching the other 5 FFI Miri tasks
     in [cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md)).
     Leave `tier` and `cache` ownership to
     [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)
     (setting `cache = false` only if the task is still in `tier = "gate"` when
     this lands). Verify `quest test --tier nightly --json` (and `--tier gate`
     if still in gate) on a synthetic `kodecs-h264/` edit no longer selects
     `miri-mediafoundation`.
4. **Fix macOS `just fuzz` 10-minute `atos` stall (`#1013`)**:
   - Provide `llvm-symbolizer` in the `.#fuzz` Nix dev shell (`nix/` /
     `flake.nix`) and export `ASAN_SYMBOLIZER_PATH` / `LLVM_SYMBOLIZER_PATH`
     in `just/fuzz.just` on Darwin so libFuzzer symbolizes new functions and
     crash stacks in milliseconds instead of stalling 600s on `atos`.
   - Verify on ARM64 macOS that `just fuzz <target> -- -max_total_time=10`
     executes hundreds of thousands of runs with symbolized output and zero
     `atos` timeouts.
5. **Verification**:
   - Record before/after CPU-seconds and wall time for `just rattle-package`
     and `scripts/bench-size.sh`, and macOS `just fuzz` throughput.
   - Run `nix develop --command just lint`, `nix develop --command just ci`,
     and `just rattle-package`.

## Hosts

- linux - measure and verify `just rattle-package`, `scripts/bench-size.sh`, `quest.toml`, and `just ci`.
- macos - verify `llvm-symbolizer` resolves the `atos` stall in `just fuzz` (`#1013`).

## Closes

- [#1013](https://github.com/moq-dev/kodecs/issues/1013)

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - re-tiers `rattle-package` and `miri-rattle-*`; this quest fixes `rattle-package`'s underlying CPU burn
- [cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md) - fixed the same `inputs` over-trigger on the other 5 FFI Miri tasks
- [bump-snek-v0-4-0-multi-root](/quest/m2/rattle-advanced-features/bump-snek-v0-4-0-multi-root.md) - later retires `just/rattle.py` staging
