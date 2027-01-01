# kodecs-rbsp-harness

Checks the translated native-Rattle RBSP crate (`rattle/rbsp`): the start code search against recorded Rattle interpreter results and a scalar reference scan, and the bit reader, CABAC engine, unit splitting and escapes against bit-by-bit models of the specifications. Unpublished.

Run from the workspace root in the Nix development shell:

```sh
just test kodecs-rbsp-harness
```

The start code test in `src/test.rs` runs both the baseline SIMD path (SSE2 on x86-64, NEON on ARM64) and, when supported, the AVX2 path over all 85 interpreter cases in `rattle/rbsp/mir/cases.txt` and 100,000 randomized buffers of varying byte distributions.
