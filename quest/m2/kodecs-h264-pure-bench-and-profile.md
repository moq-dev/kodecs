# [S] Move pure-Rust H.264 decode benches out of kodecs-h264-reference and add just profile

## Goal

Move the pure-Rust `kodecs` and `kodecs_packets` H.264 decode benchmarks (plus a single-thread encode-clip benchmark) out of `kodecs-h264-reference` into an unpublished pure-Rust bench crate outside `default-members` so `swole sim` and `swole inspect` run cleanly without linking FFmpeg/`libstdc++.so.6` (`RDRAND`/`RDSEED`) and without breaking `just test`'s sandboxed merge queue, keep `openh264` and `ffmpeg` comparisons in `kodecs-h264-reference`, and add a first-class `just profile` / `just sim` recipe.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` audit):

- ✅ Move pure-Rust H.264 benches out of `kodecs-h264-reference` and add a `just profile` / `just sim` recipe so future codec perf work stops reinventing `.tmp/` harness scripts and raiding sibling worktrees (rejected: moving benches only without `just profile`; dropping because `decoder-speed.md` closed in [moq-dev/kodecs#524](https://github.com/moq-dev/kodecs/pull/524)).

Background: `kodecs-h264-reference/benches/decode.rs` links FFmpeg → `libstdc++.so.6`, whose unpinnable `RDRAND`/`RDSEED` instructions cause `swole sim` and `swole inspect` to abort before running even Rust-only `kodecs` cases ([moq-dev/kodecs#419](https://github.com/moq-dev/kodecs/issues/419)). Across 7 recent H.264 perf PRs (`#456`, `#485`, `#499`, `#500`, `#502`, `#512`, `#517`), agents repeatedly stripped `kodecs-h264-reference` out into scratch benches and built ad-hoc `valgrind`/`callgrind` scripts in `.tmp/`.

Why outside `default-members`: `just test` runs every default member's `harness = false` benches once with `--all-features`, whereas `fetch-tests` skips `clip-` and `source-` inputs and `.inputs/` stages only `h264-*` and `opus-testvectors`. Putting clip-reading benches in `kodecs-h264-harness` would fail `just ci` on missing `clip-` streams (even behind a feature gate, because `just test` passes `--all-features`).

Implementation:

- Create an unpublished workspace member `kodecs-h264-bench` (`publish = false`, zero C/FFmpeg/OpenH264 dependencies):
  - List it in `[workspace].members`, keep it out of `default-members`, exclude it alongside `kodecs-h264-reference` in `just test` and `quest.toml`'s `[tests.test].exclude_units` and `[tests.clippy-reference].exclude_units`.
  - Keep it included in `[tests.clippy]` and add an explicit `cargo clippy -p kodecs-h264-bench --all-targets --all-features --locked -- -D warnings` branch in `just clippy` (when selected or when `just clippy` runs with no arguments) since on Linux `just clippy` delegates `--all-targets` for default members to `just test`.
- Move the pure-Rust `kodecs` and `kodecs_packets` decode benchmarks into `kodecs-h264-bench/benches/decode.rs` (sharing the clip list, `Latency` counters, and `access_units` loader via `kodecs-h264-harness` so nothing duplicates), and add a pure-Rust `kodecs` encode-clip bench in `kodecs-h264-bench/benches/encode.rs` behind an optional `encode-bench` feature (so Nightly's `--workspace --benches` continues timing `decode` without timing `encode`).
- Remove `kodecs` and `kodecs_packets` from `kodecs-h264-reference/benches/decode.rs` (keeping `openh264` and `ffmpeg` there), and confirm Nightly's `swole list -- --workspace --benches --locked` still discovers every `kodecs` and `kodecs_packets` case alongside `openh264` and `ffmpeg`.
- Add a `just sim [base] [args...]` / `just profile <filter> [args...]` recipe (entering `devShells.default` for `swole sim` / `swole inspect` on `kodecs-h264-bench`, and providing `valgrind` in an optional `.#profile` shell if callgrind line/cache dumps are needed).
- Verify `nix develop --command swole inspect "kodecs[x264-camera-main-720p]" -- -p kodecs-h264-bench --bench decode` and `swole sim` pass on x86_64 Linux without `RDRAND`/`RDSEED` errors, verify `just bench -- -p kodecs-h264-reference --bench decode` still runs `openh264` and `ffmpeg`, and run `nix develop --command just ci` (confirming `just test` stays green without `clip-` inputs).

## Closes

- [#419](https://github.com/moq-dev/kodecs/issues/419)
