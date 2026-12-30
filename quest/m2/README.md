# After m1

## Goal

Finish the native Rattle port of `kodecs-h264` and retire Verus completely
(`rattle-port/kodecs-h264/`), complete advanced Rattle and AnTT adoption
(`rattle-advanced-features/` — zero-alloc/OOM-free `Allows.antt`, verified
SIMD/SWAR/CRC scanning, proof hygiene, and the `snek-v0.3.0` pin bump), prune
dual Rattle layouts (`unify-rattle-crate-layout.md`), legacy compat crutches
(`delete-compat-crutches.md`), and fat unproven Rust shells
(`shrink-rust-shells/`), refresh `BENCHMARKS.md`
(`refresh-benchmarks-report.md`), own the remaining platform and cross-vendor
hardware video backends (`platform-hw-backends/`), push the post-Rattle codec
frontier (`h264-beat-x264-live/`, `h265-software-decoder/`,
`opus-perf-parity/`), and run recurring upstream syncs on their own schedule
without waiting for `m1`.

## Plan

Decided 2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Defer scheduled `cargo-mutants` Nightly mutation testing (dropping
  `nightly-mutation-testing.md` and closing `#874`) until `kodecs-h264`'s
  Rattle port and `shrink-rust-shells/` settle — running ~10,200 weekly mutants
  over Rust shells actively being shrunk into Rattle is premature CI overhead
  (re-evaluate once the remaining non-Rattle FFI/shell surface stabilizes;
  rejected: keeping weekly mutation testing active now).
