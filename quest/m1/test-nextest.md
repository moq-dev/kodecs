# [S] Run test binaries concurrently with cargo-nextest

## Goal

`just test` runs the workspace's test binaries concurrently, so the merge queue
waits for the slowest harness binary (about 9 s warm on desktop) instead of
their sum (about 40 s of a 45 s run; 60-136 s on the nixos runners).

## Plan

Evidence: the cost audit ([#209](https://github.com/moq-dev/kodecs/pull/209))
timed seven single-test binaries running back to back in
[run 47765444056](https://github.com/moq-dev/kodecs/actions/runs/47765444056)
(`kodecs-opus-harness` 31 s, `kodecs-h264-harness` conformance 8 s).

Settled (2026-12-07, `/quest-import` of
[#213](https://github.com/moq-dev/kodecs/issues/213)):

- ✅ cargo-nextest (rejected: splitting each harness loop with
  `std::thread::scope`, which every future harness test would have to repeat,
  and kixel-ai/swole, which only measures `#[bench]` functions).

Replace `cargo test --all-targets` in `just test` with `cargo nextest run`
over the same targets and features, keeping `cargo test --doc`. Add
`cargo-nextest` to the default dev shell from nixpkgs (cached on
cache.nixos.org) and to the tools the Nightly `windows` job pins. Carry over
anything `cargo test` relied on, such as `#[ignore]` handling for the GPU and
V4L2 recipes and tests that share process state. Measure `just test` before
and after on the same host.

## Closes

- [#213](https://github.com/moq-dev/kodecs/issues/213)
