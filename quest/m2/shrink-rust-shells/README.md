# Shrink remaining fat Rust shells into native Rattle cores

## Goal

Move the remaining non-trivial protocol, container, and decoder state-machine
logic out of oversized Rust shells (`kodecs-mpegts`, `kodecs-srt`, `kodecs-aac`,
`kodecs-flv`, `kodecs-rtmp`) into their proven native Rattle cores (`#![total]`,
`#![never_panics]`, explicit `specs/Allows.antt`), shrinking each Rust shell to
a thin `#[forbid(unsafe_code)]` adapter per `VISION.md` and `AGENTS.md`.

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

Shared rules for every child quest:

- Keep `.rt` modules `#![total]`, `#![never_panics]`, free of `unsafe`, and
  certified under `specs/Allows.antt` without weakening existing allowances.
- Land the crate's `m1` bug-fix quest first so the rewrite inherits every new
  regression test and fuzz target.
- Run `just rattle-prove` on Linux, commit refreshed `mir/` records, run
  `nix develop --command just ci`, `just semver <crate>`, and
  `just rattle-package <crate>`, plus before/after `swole` checks for codec
  hot paths per `AGENTS.md`.
