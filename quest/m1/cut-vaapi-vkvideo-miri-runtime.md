# [S] Cut miri-vaapi and miri-vkvideo runtimes under 3 minutes

## Goal

Cut `just miri kodecs-vaapi` from **17–22 minutes** (`1031.7s` in the single
`decode::test::bounds::` shard + `545.8s` in `decode::` on `public-linux-arm64`,
36.0 CPU-h/wk) down to **<3 minutes**, and `just miri kodecs-vkvideo` from
**12.5 minutes** (`685.6s` in one `mock::test` shard, including `166.2s` in
`configurable_queue_depths_wrap_and_drain_on_drop`) down to **<2 minutes**, so
`Nightly / Full Linux gate`, local FFI UB checks, and pre-release `verify-miri`
no longer burn 30+ minutes interpreting redundant loop iterations.

Non-goals: weakening or skipping any FFI UB, pointer-aliasing, leak, or
drop-sync assertion; reducing native `just test` coverage; or moving tasks
between Quest tiers (owned by
[async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)).

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit):

- ✅ **Shard the two monolithic Miri binaries (`kodecs-vaapi`
  `decode::test::bounds::` / `decode::` and `kodecs-vkvideo` `mock::test`)
  across `QUEST_WORKERS` AND bound pure-repetition loop counts under
  `cfg!(miri)` where identical FFI/aliasing/drop paths execute on every
  iteration** (rejected: keeping multi-depth 4×/5× sweeps running serially on
  1 thread for 17m under Miri; skipping the tests under `cfg_attr(miri,
  ignore)`, which would drop real UB coverage).

1. **Bound pure-repetition sweeps under `cfg!(miri)` while keeping full sweeps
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
2. **Split `kodecs-vaapi` and `kodecs-vkvideo` Miri invocations into balanced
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
3. **Verification**:
   - Measure before/after wall time and CPU-seconds on Linux for
     `nix develop --command just miri kodecs-vaapi` (target **<3m** wall) and
     `nix develop --command just miri kodecs-vkvideo` (target **<2m** wall),
     verifying the total passed test count equals the baseline (zero tests
     accidentally filtered out by disjoint shard prefixes).
   - Run `nix develop --command just test kodecs-vaapi kodecs-vkvideo` to
     confirm full native sweeps stay intact, plus `nix develop --command just ci`.

## Hosts

- linux - run and time `just miri kodecs-vaapi`, `just miri kodecs-vkvideo`, and `just ci`.

## Related

- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves all Miri suites to `tier = "nightly"` + pre-release `verify-miri`
- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into `just/miri.just`
