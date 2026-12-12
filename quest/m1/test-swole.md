# [M] Run tests concurrently with swole test

## Goal

`just test` runs the workspace's test binaries concurrently through
kixel-ai/swole's `swole test`, so the merge queue waits for the slowest
harness binary (about 9 s warm on desktop) instead of their sum (about 40 s of
a 45 s run; 60-136 s on the nixos runners). Non-goal: changing the Windows
Nightly, which keeps `cargo test` because `swole test` is Unix-only.

## Plan

Evidence: the cost audit ([#209](https://github.com/moq-dev/kodecs/pull/209))
timed seven single-test binaries running back to back in
[run 47765444056](https://github.com/moq-dev/kodecs/actions/runs/47765444056)
(`kodecs-opus-harness` 31 s, `kodecs-h264-harness` conformance 8 s).

Settled (2026-12-07, `/quest-import` of
[#213](https://github.com/moq-dev/kodecs/issues/213)):

- ✅ `swole test`, dogfooding a kixel-ai tool the flake already pins (rejected:
  cargo-nextest, a second runner whose discovery also trips on the
  `harness = false` swole benches; splitting each harness loop with
  `std::thread::scope`, which every future harness test would have to repeat).

Implementation:

- On Linux and macOS, replace `cargo test --all-targets` in `just test` with
  `swole test` over the same packages and features, keeping
  `cargo test --doc`. On Windows the recipe keeps `cargo test` (pick it by OS
  at setup, as `just verify` already does). `swole test` skips benchmarks, so
  check whether `cargo test --all-targets` gave the `harness = false` benches
  (`kodecs-opus-harness` `opus`, `kodecs-rtmp` `chunk_interleaving`) a smoke
  run worth keeping, as `cargo test --benches`.
- Add the swole CLI to the default dev shell (it sits only in `.#bench` today),
  keeping the CLI and the bench crates' `swole` dependency on one release as
  `flake.nix`'s comment requires. Bump the pin if a fix the queue needs
  landed after it. Make sure its closure substitutes from a cache
  ([nix-cache-publish](/quest/m0/nix-cache-publish.md) covers kodecs's shells).
- `swole test` sandboxes tests on Linux and gives them a deterministic clock
  that aborts on real sleeps and expired timeouts. Fix kodecs tests that rely
  on real time; where a test legitimately needs it (for example kodecs-srt's
  timers or PipeWire), run that package in a separate invocation with
  `--real-time` or `--no-sandbox` and file a kixel-ai/swole issue for anything
  swole should handle itself. It also fuses clippy with warnings denied: drop
  `just check`'s separate clippy pass only if the fused one covers every
  target that pass lints.
- The sandbox replaces `HOME`, clears `XDG_CACHE_HOME`, and denies reads
  outside the workspace, so the conformance harnesses can't see the fixtures
  `just fetch-tests` caches (`kodecs-h264-harness/src/inputs.rs` finds them
  through `HOME`/`XDG_CACHE_HOME`, `kodecs-opus-harness/src/vectors.rs`
  through a path embedded at build time). Prefer a way to expose that cache
  read-only that swole supports (file an issue if it has none); until then,
  run both harnesses in the `--no-sandbox` invocation.
- Keep `#[ignore]` handling for the GPU and V4L2 recipes. Measure `just test`
  before and after on the same host, and file swole issues for what blocks
  adoption.

## Closes

- [#213](https://github.com/moq-dev/kodecs/issues/213)
