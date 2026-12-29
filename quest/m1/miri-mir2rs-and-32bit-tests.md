# [M] Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates

## Goal

Close the two largest verification gaps in our Rattle translation layer—which
sits outside Rattle's 64-bit MIR proof—by extending `just miri` and `quest.toml`
to run Miri over `--cfg mir2rs_scalar` smoke/parity tests across our Rattle
crates and enabling `test-32bit = true` across the remaining 12 `snek.toml`
manifests (currently set only on `rattle/kodecs_yuv` and `rattle/rbsp`) so
32-bit `usize`/`NonZero` and `unsafe` runtime bugs like
[kixel-ai/snek#719](https://github.com/kixel-ai/snek/issues/719) are caught
mechanically before shipping to `wasm32` or `armv7`.

Non-goals: running Miri over full gigabyte conformance streams (keep Miri
selectors targeted and fast, covering every exported runtime/memory path in
seconds per crate); fixing upstream `mir2rs` codegen bugs in this repo (file
reproducers on `kixel-ai/snek` per `AGENTS.md` and document any temporary
crate-level exclusion with an upstream issue link).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Audit the generated `mir2rs` `unsafe` runtime under Miri (`--cfg mir2rs_scalar`)
  and enable `test-32bit = true` across all 14 Rattle crates rather than
  restricting Miri solely to the 5 Linux FFI driver crates (rejected: leaving
  `mir2rs`'s generated `unsafe` runtime un-audited by Miri; leaving 12/14
  Rattle crates without 32-bit target tests after `kixel-ai/snek#719`).

1. **Enable `test-32bit = true` across all Rattle `snek.toml` manifests**:
   - Currently only `rattle/kodecs_yuv/snek.toml:4` and `rattle/rbsp/snek.toml:5`
     set `test-32bit = true`.
   - Enable `test-32bit = true` in the other 12 crate `snek.toml` files
     (`kodecs-aac`, `kodecs-aec`, `kodecs-flv`, `kodecs-h264`, `kodecs-mp4`,
     `kodecs-mpegts`, `kodecs-opus`, `kodecs-rtmp`, `kodecs-rtsp`, `kodecs-srt`,
     `kodecs-webrtc`, `rattle/kodecs_h265`).
   - Run `just rattle-prove` on Linux and verify every crate's 32-bit
     translation passes; if any crate hits an upstream 32-bit `mir2rs` bug
     (such as `kixel-ai/snek#719` or `kixel-ai/snek#681`), file/append a
     concrete reproducer on `kixel-ai/snek` and keep `test-32bit = true`
     enabled on every passing crate with an explicit comment linking the
     upstream issue on any blocked crate.
2. **Extend `just miri` to cover `mir2rs` scalar runtimes**:
   - Ensure every Rattle crate's `build.rs` declares
     `cargo::rustc-check-cfg=cfg(mir2rs_scalar)` (currently declared only in
     `kodecs-aac`, `kodecs-aec`, and `kodecs-rbsp-harness`, coordinating with
     [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)).
   - Add a `miri-rattle` recipe (or extend `just miri` + `just/gate.just:499`)
     running `RUSTFLAGS="--cfg mir2rs_scalar" cargo miri test --locked` on fast,
     deterministic unit/parity tests (e.g. Rattle interpreter-answer `cases`
     tests, wire roundtrips, DPB/state transitions, and small frame/audio
     decode/encode tests) across our Rattle crates. Keep each crate's Miri run
     under ~30-60s so it runs comfortably in parallel under `quest.toml`.
   - Add path-scoped `[tests.miri-rattle-*]` tasks (or grouped shards) in
     `quest.toml` (`tier = "gate"`, `os = ["linux"]`, `dev_shell = "nightly"`)
     so changing any `.rt` core or `snek.toml` runs Miri on that crate's
     generated `mir2rs` runtime in the merge queue and Nightly.
   - If Miri uncovers UB in generated `mir2rs` code, file a minimal reproducer
     issue on `kixel-ai/snek` immediately (do not silence Miri UB with
     `MIRIFLAGS` hacks).
3. **Verification**:
   - Run `just rattle-prove`, commit updated `mir/` records if `snek.toml`
     digests change, and run `nix develop --command just miri`,
     `nix develop --command just ci --all`, and `just rattle-package` on Linux.

## Hosts

- linux - run `just rattle-prove`, Miri on `.#nightly`, `just ci --all`, and `just rattle-package`.

## Related

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - also declares `cfg(mir2rs_scalar)` across Rattle `build.rs` files
- [kixel-ai/snek#719](https://github.com/kixel-ai/snek/issues/719) - 32-bit `NonZero` UB in `mir2rs` motivating 32-bit + Miri coverage
- [kixel-ai/snek#681](https://github.com/kixel-ai/snek/issues/681) - `wasm32` `usize` bug in `Simd::exp_faithful`
