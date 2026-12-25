# [M] Add on-demand benchmark, quality, and binary-size report pipeline

## Goal

Turn the repository's existing `swole` benchmarks, `just compression` BD-rate/VMAF suite, Opus correctness/benchmark harnesses, and native/WASM binary-size measurements into one reproducible on-demand recipe (`just bench-report`) that emits `BENCHMARKS.md` (and machine-readable JSON) stamped with exact commit, CPU/ISA, toolchain, and `inputs.txt` pins, giving root `README.md` verifiable performance, quality, and size evidence.

Non-goals: modifying `.github/workflows/nightly.yml` or adding scheduled CI benchmark workloads (Nightly benchmark speed/reliability lives in `/quest/m0/nightly-ci-reliability-and-budget.md` and `/quest/m0/nightly-bench-speedups.md`), or adding CI regression failure gates (blocked upstream on `kixel-ai/swole#434`).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` — delegated):

- ✅ Build an on-demand `just bench-report` pipeline reusing existing `kodecs-h264-reference` and `kodecs-opus-harness` harnesses plus a stripped native/WASM binary-size harness, committing an initial provenance-stamped `BENCHMARKS.md` linked from `README.md`, with zero Nightly CI cost (rejected: running report generation in Nightly; writing a parallel custom benchmarking framework instead of reusing `swole` and `compression.rs`).

Implementation:

1. **Structured output for `kodecs-h264-reference/examples/compression.rs`**:
   - Add `--json` and `--markdown` output flags (preserving existing default CLI behavior for `just compression`) emitting deterministic BD-rate tables (PSNR, SSIM, VMAF vs x264 `medium` across `camera`, `screen`, `slides` in `live`, `live-qp`, `intra` modes) and `speed` thread-scaling tables (`1,2,4,8` threads) with stream hashes.
2. **Reproducible stripped binary-size & `.wasm` size measurement**:
   - Add a minimal unpublished binary-size measurement script/harness (reusing `kodecs-h264-harness` / `kodecs-opus-harness` or a small isolated check invoked only by `just bench-report`, never entering published crates or `just ci`) measuring stripped release sizes (delta over empty binary, matching `kodecs-opus-harness/CANDIDATES.md`'s methodology) for:
     - `kodecs-h264`: `--no-default-features` (syntax-only), `decode`-only, and `decode+encode` vs `openh264 2.7.0` and `libavcodec` shared libraries.
     - `kodecs-opus`: decode-only (LTO/DCE) and decode+encode vs `libopus 1.6.1` shared library.
     - `.wasm` (`wasm32-unknown-unknown`, `opt-level = "z"`, `wasm-opt -Oz` raw and brotli/gzip when available).
3. **Unified on-demand `just bench-report` recipe (`justfile`)**:
   - Orchestrate: (a) `swole bench --report` on `kodecs-h264-reference` (`decode` including `kodecs_packets` 1200B streaming latency vs FFmpeg & OpenH264, explicitly annotating OpenH264's 9/10 High-profile capture errors from `tests/clips.rs`), (b) `just compression --markdown` (BD-rate & multi-thread speed), (c) `swole bench --report` + `examples/report` summary on `kodecs-opus-harness` (vs scalar & SIMD `libopus 1.6.1` + RFC 8251 12/12 pass summary), and (d) binary/WASM size table.
   - Render `BENCHMARKS.md` and `.tmp/benchmarks.json` with a provenance header (git SHA, CPU model & ISA flags, OS/kernel, Rust version, `flake.lock` nixpkgs rev, `inputs.txt` digest, and exact repro commands).
4. **Generate initial `BENCHMARKS.md` and link from `README.md`**:
   - Run `just bench-report` on Linux (under `quest gate`), commit `BENCHMARKS.md`, and add a short summary + link in root `README.md`.
5. **Verification**:
   - Run `nix develop --command just ci` and `nix develop --command just reference`.
   - Verify `just bench-report` runs end to end from clean `.tmp/` and reproduces deterministic `compression` hashes and valid Markdown tables.

## Hosts

- linux - runs `kodecs-h264-reference` (`.#reference` shell with FFmpeg, x264, libvmaf, OpenH264 2.7.0) and `swole`

## Related

- [Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget](/quest/m0/nightly-ci-reliability-and-budget.md) - Nightly benchmark scheduling stays separate from this on-demand report
- [Cut Nightly Rust benchmark runtime 4x via lazy Opus references and C-reference filtering](/quest/m0/nightly-bench-speedups.md) - also speeds up `kodecs-opus-harness` benchmarks invoked by `just bench-report`
- [Gate wasm32-unknown-unknown compilation for pure-Rust codecs](/quest/m2/dx-and-demos/wasm32-compile-gate.md) - enables the `.wasm` size rows when present
