# kodecs-aec-harness

Tests, parity checks, and benchmarks for [`kodecs-aec`](../kodecs-aec). Unpublished.

Run from the workspace root in the Nix development shell:

```sh
just test kodecs-aec kodecs-aec-harness
./kodecs-aec-harness/parity.sh
nix develop .#bench --command ./kodecs-aec-harness/wasm-bench.sh
just bench -- -p kodecs-aec-harness --bench aec
```

## What it checks

- `tests/echo.rs` runs calls in synthetic rooms (convergence, double talk, stereo, clipping, delay jumps, and clock drift).
- `tests/ns.rs` evaluates noise suppression at 16 kHz, and `tests/agc2.rs` evaluates gain control at 16, 32, and 48 kHz, over steady noises, speech, and knocks.
- `tests/audio.rs` exercises the public pipeline across 10 ms frame boundaries.
- `tests/recovery.rs` runs clean speech after extreme calls and rejected non-finite frames, with and without the limiter.
- `tests/alloc.rs` installs a counting allocator and verifies zero heap allocations during processing after construction.
- `tests/fuzz.rs` replays edge cases and saved regressions for `aec_cancel`, `aec_limiter`, `aec_ns_agc2`, and `aec_resample` on stable.
- `parity.sh` replays the Rattle MIR cases and two whole calls (`examples/parity.rs`) natively and in both scalar and `+simd128` WebAssembly under Node (`--wasm-only` skips the native run). In `just ci`, `swole test --examples` runs the native checks and `just wasm-parity` runs the WebAssembly checks.
- `wasm-bench.sh` measures optimized Brotli size and per-frame time for the standalone WebAssembly probe (`examples/wasm_bench.rs`), scalar and `+simd128`.
- `design.py` verifies (or with `--write`, regenerates) the FIR filter bank taps in `kodecs-aec/src/taps.rt` and FFT tables in `turns.rt`.
