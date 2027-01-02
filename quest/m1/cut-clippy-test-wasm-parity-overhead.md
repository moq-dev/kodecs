# [S] Cut redundant work in just clippy, just test, and just wasm-parity

## Goal

Cut wall-clock and CPU waste across the three remaining core `tier = "gate"`
tasks — bringing `just clippy` (4.4–5.8m) down to **<90s**, `just test`
(4.5m full / 8.3m p90) down to **<2.5m**, and `just wasm-parity` (1.9–3.4m)
down to **<60s** so even a full-workspace `main` merge finishes in ~4–6 minutes
(well under the 10-minute ceiling, `kixel-ai/quest#3220`) — and fix `#1098`
(`kodecs-yuv::bench/convert_4k` exceeding swole's 60s timeout on x86-64).

Non-goals: dropping native `cargo doc` from `just clippy`; removing
`wasm-parity` from `tier = "gate"` (it is the primary PR-time 32-bit and
scalar-vs-SIMD128 `mir2rs` oracle once `miri-rattle-*` moves to `nightly`); or
weakening any unit/integration test assertions.

## Plan

Decided 2027-01-02 (Orchestrator, `/quest-plan` 10-minute merge & compute ROI
audit implementing `kixel-ai/quest#3220`):

- ✅ **Drop redundant Windows GNU `cargo doc` for non-Windows crates (keep
  `kodecs-mediafoundation` only), drop `--benches` execution from `just test`
  (compile/lint benches in `just clippy` instead), add `kodecs-yuv.opt-level =
  3` (`#1098`), delete the redundant 43s `kodecs-aec` scalar rebuild, and batch
  `just wasm-parity` into 2 workspace `cargo build` calls with unique example
  names** (rejected: moving `wasm-parity` to Nightly, which would leave PRs
  without 32-bit/+simd128 oracle checks; naively parallelizing Cargo
  invocations inside `just clippy` against one `CARGO_TARGET_DIR`, which
  serializes on `target/.cargo-lock`).

1. **Trim `just clippy` (`just/gate.just` or `just/clippy.just`)**:
   - Scope `cargo doc --target x86_64-pc-windows-gnu --no-deps --all-features
     --locked` strictly to `kodecs-mediafoundation` (when selected) instead of
     all 27 workspace crates — eliminates ~85–90s of redundant Windows `-O3`
     doc compilation on every full or codec PR (`cargo check --target
     x86_64-pc-windows-gnu` + native `cargo doc` + `Nightly / Windows` already
     cover all other crates).
   - Keep `just test-cargo doc` (native rustdoc) in `just clippy`.
   - Add `just test-cargo check "${packages[@]}" --benches --all-features
     --locked` (using the `clippy-driver` wrapper so benches stay compile- and
     lint-checked after `--benches` execution is removed from `just test`).
   - Standardize `--config 'profile.dev.debug="line-tables-only"'` and
     `--remap-path-prefix` on cross-target checks so `mbx` cache hit rates
     improve across hosts.
2. **Trim `just test` and fix `#1098` (`Cargo.toml`, `just/gate.just` or
   `just/test.just`)**:
   - Add `kodecs-yuv.opt-level = 3` to `[profile.dev.package]` in root
     `Cargo.toml` (closes `#1098`; `kodecs-yuv` was the sole SIMD pixel crate
     missing from `[profile.dev.package]`).
   - Remove `--benches` execution from `just test-sandboxed`, `just test-host`,
     and the Windows `nextest` per-bench loop (`just/gate.just:447-455`):
     executing 25 benchmark binaries in dev profile on every PR burns compile +
     run time (and directly contributes to `#1098` and Nightly Windows 60m
     timeouts); `just clippy` verifies benches compile/lint and Nightly
     benchmarks execute them in release mode.
   - Delete the redundant `RUSTFLAGS="--cfg mir2rs_scalar -D warnings" swole
     test -- --package=kodecs-aec --lib --locked` block (`just/gate.just:479-481`),
     which recompiled dependencies from `proc-macro2` up (~43s) on every
     workspace or `kodecs-aec` run: `kodecs-aec-harness/examples/parity.rs`
     already executes all `kodecs-aec/mir/cases.txt` cases and `calls.rs` under
     both `--cfg mir2rs_scalar` and `+simd128` in `wasm-parity`, and
     `miri-rattle-aec` runs `--lib` under `--cfg mir2rs_scalar`.
   - Audit the slowest remaining individual tests in `swole test` (any test
     >15s on Linux) and record a timing breakdown in PR `## Validation`; fix
     any obvious non-essential bloat without reducing coverage.
3. **Batch `just wasm-parity` (`Cargo.toml`s + `just/gate.just` or
   `just/test.just`)**:
   - Give each of the 8 parity examples a unique Cargo binary name to prevent
     `parity.wasm` output filename collisions when building together in one
     workspace invocation: add `[[example]] name = "parity-<crate>" path =
     "examples/parity.rs"` in `kodecs-aac-harness`, `kodecs-aec-harness`,
     `kodecs-h264-harness`, `kodecs-h265`, `kodecs-mp4`, `kodecs-opus-harness`,
     `kodecs-webrtc`, and `kodecs-yuv` (updating any references in
     `just/gate.just` / `just/miri.just` / `README.md`).
   - Rewrite `just wasm-parity` so all selected crates build in **2 batched
     `cargo build --locked --profile wasm-parity --target wasm32-unknown-unknown`
     invocations** (one with `RUSTFLAGS="--cfg mir2rs_scalar"`, one with
     `RUSTFLAGS="-C target-feature=+simd128"`, passing `--features
     kodecs-h265/internals` whenever `kodecs-h265` is in the batch) instead of
     16 serial `cargo build` calls, and run the resulting `.wasm` binaries in
     Node in parallel (`xargs -P`).
4. **Verification**:
   - Run `nix develop --command just test-sandboxed kodecs-yuv` on x86-64 Linux
     (confirming `#1098` passes cleanly and quickly).
   - Measure before/after wall times on Linux for `just clippy`, `just test`,
     and `just wasm-parity` (both full-workspace and single-crate `kodecs-h264`).
   - Verify a synthetic type error in a bench target fails `just clippy`
     (proving benches stay compile/lint-checked) and a synthetic failure in one
     `wasm-parity` binary fails `just wasm-parity` loudly.
   - Run `nix develop --command just lint` and `nix develop --command just ci`.

## Hosts

- linux - measure x86-64/ARM64 `clippy`, `test`, `wasm-parity`, and `#1098` fix.

## Closes

- [#1098](https://github.com/moq-dev/kodecs/issues/1098)

## Related

- [scope-quest-invalidation-and-split-gate-recipes](/quest/m1/scope-quest-invalidation-and-split-gate-recipes.md) - splits `just/gate.just` into per-domain modules
- [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md) - moves `miri-*` and `rattle-package` to `tier = "nightly"`
- [ci-and-invariants-hardening](/quest/m1/ci-and-invariants-hardening.md) - also references `kodecs-aac-harness --example parity`
