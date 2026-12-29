# kodecs-rbsp-harness

Checks the translated native-Rattle RBSP start code search (`rattle/rbsp`) against recorded Rattle interpreter results and a scalar reference scan. Unpublished.

Run from the workspace root in the Nix development shell:

```sh
just test kodecs-rbsp-harness
```

`src/test.rs` runs both the baseline SIMD path (SSE2 on x86-64, NEON on ARM64) and, when supported, the AVX2 path over all 85 interpreter cases in `rattle/rbsp/mir/cases.txt` and 100,000 randomized buffers of varying byte distributions.
