# [S] Cut miri-vaapi CPU burn, fix FFI Miri over-triggering, and cap Miri concurrency

## Goal

Eliminate the single largest blocking FFI CPU sink in `just ci` (`miri-vaapi`:
14.18 CPU-h / 22.7% of all observed gate task CPU, 1,964 CPU-s avg / 3,092
CPU-s p90 across 48 runs, plus `miri-nvenc` 1.88 CPU-h across 45 runs) by:
1. Fixing a `quest.toml` trigger bug where listing `kodecs-h264/`,
   `kodecs-h265/`, `rattle/rbsp/`, `kodecs-h264-harness/`, and
   `inputs/h264-*.txt` in FFI `miri-*` `inputs` causes every codec PR (>1,300
   touches/7d) to run 5 FFI Miri suites — directly contradicting
   `quest.toml:171-172` (*"Run Miri on FFI crate changes... Nightly runs every
   suite daily to cover source changes in the codec crates they call"*).
2. Cutting `kodecs-vaapi`'s per-run Miri CPU by ≥70% (from ~1,964 CPU-s to
   <500 CPU-s) by trimming redundant interpreted sweep iterations under
   `#[cfg(miri)]` while preserving 100% of unsafe FFI call, aliasing, lifetime,
   and leak coverage.
3. Enforcing a `QUEST_WORKERS` process cap in `just miri` (`miri-crates`) so
   multi-crate Miri runs stop spawning unbounded background processes that
   spike host RAM to 62–70 GiB.

Non-goals: removing FFI `miri-*` from `tier = "gate"` (they test handwritten
`unsafe` and caught 4 failures in `miri-vaapi`/`miri-nvenc` over 30d); moving
`miri-rattle-*` to `tier = "nightly"` (owned by
[async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md));
or weakening any `kodecs-vaapi` native or hardware test coverage.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` CPU-first CI audit):

- ✅ **Drop `kodecs-h264/`, `kodecs-h265/`, `rattle/rbsp/`,
  `kodecs-h264-harness/`, and `inputs/h264-*.txt` from `inputs` of FFI
  `miri-{vaapi,nvenc,mediacodec,videotoolbox,vkvideo}` and set `cache = false`
  on those 5 tasks** (rejected: keeping codec crates in `inputs`, which in
  Quest selects the task on every H.264/H.265/RBSP PR; omitting `inputs` while
  leaving `cache = true`, which would violate `quest.toml:20` by allowing stale
  cached passes across codec changes). Because `miri-vaapi` only hit the cache
  4 times vs 48 runs anyway, scoping selection strictly to `paths =
  ["kodecs-<ffi>/"]` with `cache = false` eliminates ~70–80% of all FFI Miri
  runs with zero stale-cache risk while `Nightly / Full Linux gate` covers
  cross-crate codec changes daily.
- ✅ **Reduce actual Miri interpreted CPU work inside `kodecs-vaapi` tests
  rather than merely adding more parallel shards** (rejected: sharding-only
  changes that lower wall time while leaving 1,964–3,092 CPU-s/run unchanged or
  higher from extra Cargo/Miri process startup overhead).

1. **Fix FFI Miri trigger over-selection in `quest.toml:184-247`**:
   - For `[tests.miri-mediacodec]`, `[tests.miri-vaapi]`, `[tests.miri-nvenc]`,
     `[tests.miri-videotoolbox]`, and `[tests.miri-vkvideo]`:
     - Keep `tier = "gate"` and `paths = ["kodecs-<crate>/"]`.
     - Remove `kodecs-h264/`, `kodecs-h265/`, `rattle/rbsp/`,
       `kodecs-h264-harness/`, `inputs/h264-*.txt`, and
       `kodecs-h264/tests/data/` from `inputs` (keeping only any crate-local
       recipe file such as `just/miri.just` if split).
     - Set `cache = false` with a concise comment explaining that omitted
       transitive codec crates stay uncached per `quest.toml:20` and are
       covered daily by `Nightly / Full Linux gate`.
   - Verify with `quest test --tier gate --json` on a synthetic `kodecs-h264/`
     edit that none of the 5 FFI Miri tasks are selected, while a
     `kodecs-vaapi/` edit selects `miri-vaapi`.
2. **Profile and cut `kodecs-vaapi` Miri CPU burn by ≥70%**:
   - Measure per-test Miri CPU/wall time across `kodecs-vaapi`'s 205 unit tests
     (`encode.rs`, `encode/test.rs`, `decode.rs`, `decode/test.rs`,
     `decode/test/bounds/`, `decode/h265/test.rs`, `vpp/test.rs`,
     `fuzz/test.rs`).
   - Under `#[cfg(miri)]`, bound pure parameter-sweep loops, synthetic frame
     dimensions, and multi-frame counts to representative boundary cases
     (matching the existing `cfg!(miri)` pattern in
     `kodecs-vaapi/src/encode/h265.rs:874`,
     `kodecs-vaapi/src/decode/test/bounds/h264.rs:667`, and
     `kodecs-vaapi/src/fuzz/test.rs:30`) while keeping every distinct unsafe
     FFI call, buffer/surface lifecycle, error rollback, and `leaks_*` test
     exercised under Miri and keeping full sweeps intact on native/ASan builds.
   - Re-balance `kodecs-vaapi`'s Miri shards in `just/gate.just:971-983` (or
     `just/miri.just` after splitting) so no single catch-all shard runs ~100
     tests sequentially, without adding excessive per-shard process overhead.
3. **Bound Miri background concurrency with `QUEST_WORKERS`**:
   - In `miri-crates` (`just/gate.just:792-996`), replace unbounded `&` fan-out
     with a concurrency-limited launcher respecting `${QUEST_WORKERS:-6}`
     (matching `just semver` at `just/gate.just:642`, while preserving per-shard
     failure reporting and the `awk` passed-test assertion).
4. **Verification**:
   - Record before/after `just miri kodecs-vaapi` total CPU-seconds and wall
     time in PR `## Validation`, confirming ≥70% CPU reduction with zero
     dropped unsafe code paths or `leaks_*` checks.
   - Verify `quest test --tier gate --json` selection on synthetic
     `kodecs-h264/` vs `kodecs-vaapi/` edits.
   - Run `nix develop --command just ci`.

## Hosts

- linux - profile and run `just miri kodecs-vaapi` and `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves the 14 `miri-rattle-*` suites to `tier = "nightly"`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into `just/miri.just` and adds `cpus`/`memory` budgets
