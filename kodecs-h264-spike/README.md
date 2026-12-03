# kodecs-h264-spike

The spike's remaining module, `mc`, implements luma 6-tap motion compensation
(8.4.2.2.1) in scalar Rust, AVX2 intrinsics, and AVX2 assembly. Verus proves
`mc::predict` meets the kernel memory contract for every motion vector.

```bash
nix develop --command just verify
nix develop --command cargo test -p kodecs-h264-spike
nix develop --command taskset -c 2 cargo run --release --example mc_bench -p kodecs-h264-spike
```

The original spike measured the following before the parsers moved into
kodecs-h264.

## Measurements

Verus 0.2026.11.22: 119 items verified in about 3 seconds.

| Area | Proof lines | Code lines | Ratio |
|---|---|---|---|
| Parsers | 361 | 1152 | 0.31 |
| Motion compensation call site | 237 | 201 | 1.18 |
| Total | 598 | 1353 | 0.44 |

Proof lines are specs, invariants, asserts, and lemmas; the kernels and the
plain-Rust differential check are outside both counts.

`mc_bench` on a Ryzen 9 5900XT pinned to one core, in nanoseconds per 16x16
block, best of three runs:

| Kernels | H | V | HV | `predict` |
|---|---|---|---|---|
| Scalar | 722 | 723 | 3344 | 1938 |
| Intrinsics | 44.7 | 44.1 | 84.0 | 111.1 |
| `global_asm!` | 42.0 | 40.7 | 73.4 | 103.8 |

An earlier measurement, without the runtime check below, had `global_asm!` 9,
11, and 16% ahead of intrinsics on H, V, and HV, and 8% on `predict`.

The safe `mc::filter` around the assembly costs about 4 ns per call (73.5
against 69.5 ns for HV called directly). About 1.5 ns of that is a runtime
check of the kernels' contract, which guards callers Verus never saw: Rust
erases the precondition Verus proves at this crate's own calls. `predict`
first took 262 ns, with heap buffers for the intermediate block and a scalar
average; stack buffers and an AVX2 average brought it to 100.
