# Move all remaining pure-crate Rust logic into native Rattle cores

## Goal

Move all remaining production Rust logic across `kodecs`'s 13 pure
codec/container/protocol crates into proven native Rattle cores (`#![total]`,
`#![never_panics]`, explicit `specs/Allows.antt`, zero `unsafe` in `.rt`),
including `kodecs-h264`'s remaining decoder/syntax shells and encoder
heuristics/rate control/ME/wavefront rows, `kodecs-h265`, `kodecs-mpegts`,
`kodecs-rtmp`, `kodecs-srt`, `kodecs-webrtc` (non-DTLS), `kodecs-mp4`,
`kodecs-rtsp`, `kodecs-aec`, and `kodecs-yuv`. Each crate moves as a cohesive
pipeline with zero mid-pipeline Rust↔Rattle FFI hops so net code size, speed,
and OOM atomicity hold.

Non-goals: blocking `m1` bug, OOM, or speed-recovery fixes (land `m1` first so
each rewrite inherits its regression tests and baseline speed); retiring the
final thin `Display`/`Error`/feature-gated `mir2rs` crate-surface adapter
shells or third-party crypto/DTLS crates (owned by
[retire-rust-shells](/quest/m3/retire-rust-shells/README.md) once
[kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) and
[kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) land).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Split remaining pure-crate shell rewrites into one `m2` quest per crate
  (`kodecs-mpegts`, `kodecs-srt`, `kodecs-aac`, `kodecs-flv`, `kodecs-rtmp`),
  gating `kodecs-srt` on `srt-fallible-alloc.md` (`rattle#109`). (The 2026-12-31
  exclusion of `kodecs-h264`'s encoder heuristics is superseded below.)

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ Partially revert the negative-ROI portions of `kodecs-mpegts` `#989`
  ([mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md)) and
  `kodecs-rtmp` `#987`
  ([rtmp-partial-revert-987](/quest/m1/rtmp-partial-revert-987.md)), and require
  remaining shell shrinks to justify net code size, performance, and functional
  invariants rather than porting trivial wrappers across FFI boundaries at a
  speed or OOM-abort cost (rejected: keeping `#989`/`#987` as-is; full reverts
  of `#989`/`#987`).

Decided 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite,
[#1011](https://github.com/moq-dev/kodecs/pull/1011)):

- ✅ **Supersede prior "stay in Rust" boundaries for `kodecs-h264` encoder
  heuristics, `kodecs-mpegts`, `kodecs-rtmp`, and remaining pure-crate shells**
  under the repo-wide directive to get completely off hand-written Rust across
  all repos except `kixel-ai/rind` while continuing to publish crates via
  `snek`/`mir2rs`:
  - Keep `m1`'s [mpegts-partial-revert-989](/quest/m1/mpegts-partial-revert-989.md)
    and [rtmp-partial-revert-987](/quest/m1/rtmp-partial-revert-987.md) intact
    and keep the 24h-audit discipline against bloated mid-pipeline FFI hops,
    heap churn, or OOM aborts; re-port `kodecs-mpegts` and `kodecs-rtmp` as
    cohesive whole-pipeline `.rt` cores with net simplicity and strict
    `just bench` speed parity.
  - Port `kodecs-h264`'s remaining decoder/syntax shells and its encoder rate
    control, macroblock/inter/High 8x8 analysis, and wavefront row threads into
    `.rt` (amending [rattle-advanced-features](/quest/m2/rattle-advanced-features/README.md)'s
    2026-12-28 `examples/zlib` split, and gating only `encode/rows.rs` on
    [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933) for
    `mir2rs` `std::thread` support).
  - Port remaining production Rust logic in `kodecs-h265`, `kodecs-srt`,
    `kodecs-webrtc` (non-DTLS), `kodecs-mp4`, `kodecs-rtsp`, `kodecs-aec`, and
    `kodecs-yuv`.
  - Keep `VISION.md` and `AGENTS.md` untouched until explicit maintainer
    agreement on wording updates.

Shared rules for every child quest:

- Keep `.rt` modules `#![total]`, `#![never_panics]`, free of `unsafe`, and
  certified under `specs/Allows.antt` without weakening existing allowances.
- Port cohesive pipeline stages together with net simplicity and no binary/WASM
  size bloat so no hot path pays per-packet, per-slice, or per-macroblock
  Rust↔Rattle FFI round-trips, and verify zero speed or BD-rate regressions
  (`just bench origin/main`, plus `just compression` for H.264 encoder changes)
  and zero `handle_alloc_error` aborts.
- Land any required `m1` bug-fix or perf-recovery quest on the crate before
  claiming its `m2` rewrite.
- Run `just rattle-prove` on Linux, commit refreshed `mir/` records, run
  `nix develop --command just ci`, `just semver <crate>`, and
  `just rattle-package <crate>`.
