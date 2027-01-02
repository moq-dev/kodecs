# [S] Cut miri-vaapi and miri-vkvideo runtimes under 3 minutes and drop transitive vaapi triggers

## Goal

Cut `just miri kodecs-vaapi` from **17–22 minutes** (`1031.7s` in the single
`decode::test::bounds::` shard + `545.8s` in `decode::` on `public-linux-arm64`,
36.0 CPU-h/wk) down to **<3 minutes**, cut `just miri kodecs-vkvideo` from
**12.5 minutes** (`685.6s` in one `mock::test` shard, including `166.2s` in
`configurable_queue_depths_wrap_and_drain_on_drop`) down to **<2 minutes**, and
stop H.264/H.265 PRs from triggering `miri-vaapi` (removing `kodecs-h264/`,
`kodecs-h265/`, and `rattle/rbsp/` from `[tests.miri-vaapi].inputs` so it
matches the other 8 FFI Miri tasks' documented rule at `quest.toml:174`),
keeping FFI Miri fast inside `tier = "gate"` and well within the 10-minute
`main` merge ceiling (`kixel-ai/quest#3220`).

Non-goals: weakening or skipping any FFI UB, pointer-aliasing, leak, or
drop-sync assertion; reducing native `just test` coverage; or moving FFI
`miri-*` suites out of `tier = "gate"` (they stay in `tier = "gate"` per
[async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)).

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit):

- ✅ **Shard the two monolithic Miri binaries (`kodecs-vaapi`
  `decode::test::bounds::` / `decode::` and `kodecs-vkvideo` `mock::test`)
  across `QUEST_WORKERS`, bound pure-repetition loop counts under `cfg!(miri)`
  where identical FFI/aliasing/drop paths execute on every iteration, and drop
  transitive codec `inputs` from `[tests.miri-vaapi]` (matching the other 8 FFI
  Miri tasks, with `Nightly / Full Linux gate` covering cross-crate
  interactions daily)** (rejected: keeping multi-depth 4×/5× sweeps running
  serially on 1 thread for 17m under Miri; skipping the tests under
  `cfg_attr(miri, ignore)`, which would drop real UB coverage; triggering
  `miri-vaapi` on every H.264/H.265 PR while leaving `cache = false`).

1. **Remove transitive codec triggers from `[tests.miri-vaapi]` (`quest.toml`)**:
   - Change `[tests.miri-vaapi].inputs` from
     `[".gitattributes", "just/rattle.py", "snek.toml", "kodecs-h264/", "kodecs-h265/", "rattle/rbsp/"]`
     to `[".gitattributes", "just/rattle.py", "snek.toml"]` (matching
     `miri-mediacodec`, `miri-mediafoundation`, `miri-nvenc`,
     `miri-videotoolbox`, and `miri-vkvideo`, which already omit transitive
     codec sources with `cache = false` and rely on `Nightly / Full Linux gate`
     for cross-crate daily coverage).
2. **Bound pure-repetition sweeps under `cfg!(miri)` while keeping full sweeps
   native**:
   - In `kodecs-vaapi/src/decode/test/bounds.rs`:
     - `h264_live_surfaces_stay_bounded` (`106.5s` under Miri) and
       `h265_live_surfaces_stay_bounded` (`66.4s` under Miri): test
       `depths = if cfg!(miri) { &[1, 2][..] } else { &[1, 2, 3, 4][..] }`
       (depths 1 and 2 already exercise both single-slot and pipelined
       multi-slot surface reuse, eviction, and drop-sync under Miri; native
       `just test` keeps `[1, 2, 3, 4]`).
     - Inspect the other 40–74s tests in `kodecs-vaapi/src/decode/test/bounds/h264.rs`
       (`joining_at_a_non_reference_picture_leaves_no_gap` `73.8s`,
       `a_refused_idr_sequence_does_not_resurrect_the_previous_idr` `61.3s`,
       `a_format_changing_idr_honors_no_output_of_prior_pics` `53.1s`,
       `idr_id_and_cycle_deltas_identify_a_picture` `51.5s`,
       `failed_sequence_changes_keep_the_old_references_and_reorder_tail` `43.8s`,
       `an_sps_change_forgets_the_previous_order_count` `43.6s`) to eliminate
       any unnecessary multi-frame/large-dimension synthetic picture overhead
       under Miri (e.g. smaller valid coded dimensions or fewer repeated filler
       frames while preserving every DPB/MMCO/POC/rebuild transition).
   - In `kodecs-vkvideo/src/mock/test.rs`:
     - `configurable_queue_depths_wrap_and_drain_on_drop` (`166.2s` under
       Miri): under `cfg!(miri)` iterate `depths = &[1, 2]` with 1 full wrap
       cycle instead of `[1, 2, 3, 4, 8]` × 3 cycles (still exercises
       `QueueFull`, wrap-around, flush, drain, and full-queue `Drop` fence wait
       with ~5–6× fewer interpreted frames; native `just test` keeps `[1, 2, 3,
       4, 8]`).
     - Inspect `mid_queue_failures_at_depth_four_sync_and_leak_nothing` (`72.8s`)
       and `decode_failure_drains_before_recovery` (`70.9s`) for redundant
       frame/buffer sizes under Miri without dropping any failure injection
       branch.
3. **Split `kodecs-vaapi` and `kodecs-vkvideo` Miri invocations into balanced
   parallel shards (`just/gate.just` or `just/miri.just`)**:
   - In `kodecs-vaapi`: split `decode::test::bounds::` (`42` tests, currently 1
     serial shard taking `1032s`) into 3–4 disjoint shards (e.g. `bounds::h264::`
     split cleanly by prefix vs non-`h264::` bounds) and split `decode::`
     (`44` tests, `546s`) into 2–3 disjoint shards, ensuring every single test
     remains covered (verify total `passed` count matches before/after).
   - In `kodecs-vkvideo`: split the catch-all `mock:: --skip mock::test::a_
     --skip mock::test::every_call` shard (`19` tests, `686s`) into 3–4
     disjoint shards (e.g. `mock::test::decode_` vs `mock::test::configurable_`
     + `mock::test::mid_queue_` vs remainder) so no single shard exceeds ~90s.
   - Ensure the `rattle` (`x86_64` + `armv7`) portable-core shards stay fast
     and disjoint from the host mock shards.
4. **Verification**:
   - Measure before/after wall time and CPU-seconds on Linux for
     `nix develop --command just miri kodecs-vaapi` (target **<3m** wall) and
     `nix develop --command just miri kodecs-vkvideo` (target **<2m** wall),
     verifying the total passed test count equals the baseline (zero tests
     accidentally filtered out by disjoint shard prefixes).
   - Verify with `quest test --tier gate --json` on a synthetic `kodecs-h265/`
     diff that `miri-vaapi` is no longer selected.
   - Run `nix develop --command just test kodecs-vaapi kodecs-vkvideo` to
     confirm full native sweeps stay intact, plus `nix develop --command just ci`.

## Hosts

- linux - run and time `just miri kodecs-vaapi`, `just miri kodecs-vkvideo`, and `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - keeps FFI `miri-*` in `tier = "gate"` while moving `miri-rattle-*` and `rattle-package` to `tier = "nightly"`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into `just/miri.just`
