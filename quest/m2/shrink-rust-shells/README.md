# Shrink remaining fat Rust shells into native Rattle cores

## Goal

Move `kodecs-srt`'s remaining non-trivial protocol logic out of its oversized
Rust shell into its proven native Rattle core (`#![total]`, `#![never_panics]`,
explicit `specs/Allows.antt`), shrinking the shell to a thin
`#[forbid(unsafe_code)]` adapter per `VISION.md` and `AGENTS.md`. The
`kodecs-aac`, `kodecs-flv`, `kodecs-mpegts`, and `kodecs-rtmp` shrinks landed,
and the parts of the last two that the partial reverts below return to Rust
stay there.

Non-goals: porting `kodecs-h264`'s `f64` rate control (`encode/rate.rs`) or
motion/mode search heuristics (`encode/macroblock/`) into `.rt` (explicitly
settled as tested Rust heuristics in `kodecs-h264/README.md` and
[rattle-advanced-features](/quest/m2/rattle-advanced-features/README.md));
blocking `m1` bug fixes (fix concrete bugs in `m1` first so each rewrite
inherits its regression tests).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Split remaining pure-crate shell rewrites into one `m2` quest per crate
  (`kodecs-mpegts`, `kodecs-srt`, `kodecs-aac`, `kodecs-flv`, `kodecs-rtmp`),
  gating `kodecs-srt` on `srt-fallible-alloc.md` (`rattle#109`), and excluding
  `kodecs-h264`'s encoder heuristics per the recorded `examples/zlib` split
  (rejected: bundling AAC/FLV/RTMP into one multi-crate rewrite; porting H.264
  encoder heuristics into `.rt`).

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ Partially revert the negative-ROI portions of `kodecs-mpegts` `#989`
  ([mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md)) and
  `kodecs-rtmp` `#987`
  ([rtmp-partial-revert-987](/quest/m1/rtmp-partial-revert-987.md)), and require
  remaining shell shrinks (`kodecs-srt`) to justify net code size, performance,
  and functional invariants rather than porting trivial wrappers across FFI
  boundaries at a speed or OOM-abort cost (rejected: keeping `#989`/`#987`
  as-is; full reverts of `#989`/`#987`).

Shared rules for every child quest:

- Keep `.rt` modules `#![total]`, `#![never_panics]`, free of `unsafe`, and
  certified under `specs/Allows.antt` without weakening existing allowances.
- Justify every moved module with real functional invariants or net simplicity
  without introducing hot-path speed regressions (`just bench origin/main`),
  old-Rust copies beyond the differential oracle a moved module needs, or `handle_alloc_error` aborts.
- Land any open `m1` bug-fix quest on the crate before claiming its `m2` shrink
  (or fold remaining bug fixes into the shrink when both are ready at once,
  avoiding back-to-back rewrites of the same files).
- Run `just rattle-prove` on Linux, commit refreshed `mir/` records, run
  `nix develop --command just ci`, `just semver <crate>`, and
  `just rattle-package <crate>`, plus before/after `swole` checks for codec
  hot paths per `AGENTS.md`.
