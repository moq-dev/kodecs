# Shrink fat unproven Rust shells and expand klaw models

## Goal

Shrink the three largest unproven Rust shells sitting inside "Rattle-ported"
protocol/container crates—`kodecs-mpegts` (8.1k prod Rust LoC vs 1.6k `.rt`),
`kodecs-srt` (8.4k prod Rust LoC vs 4.6k `.rt`), and `kodecs-rtmp` (3.3k prod
Rust LoC vs 2.3k `.rt`)—so their stateful parsing, demuxing, scheduling, and
session logic runs inside `#![total]`, `#![never_panics]`, `specs/Allows.antt`
Rattle cores with genuinely thin `#[forbid(unsafe_code)]` Rust shells (like
`kodecs-aec`'s 39 LoC and `kodecs-opus`'s 908 LoC), and expand exhaustive
`klaw` state-machine model checks to the remaining stateful crates
(`kodecs-rtsp`, `kodecs-mp4`, `kodecs-mpegts`, `kodecs-nvenc`).

Non-goals: porting cryptographic primitives (HaiCrypt AES/HMAC in `kodecs-srt`),
`bytes::Bytes` zero-copy payload storage, `std::time::Instant` adapters, or
FFI driver syscalls into `.rt`; changing public Rust crate APIs unless a
cleanup genuinely removes misuse surface.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Split shell-shrinking and `klaw` expansion into four independent parallel
  `[M]` quests (`kodecs-mpegts`, `kodecs-srt`, `kodecs-rtmp`, and
  `klaw-models`) so each crate's unproven Rust surface is shrunk and model-checked
  incrementally without monolithic PRs (rejected: leaving 20k+ LoC of pure
  protocol/container logic outside Rattle proofs after "porting" those crates).

Shared rules for every child quest:

- Keep `.rt` cores `#![total]`, `#![never_panics]`, zero `unsafe`, and
  covered by `specs/Allows.antt` (`no_more` for zero-alloc hot paths,
  `fallible_allocations` for dynamic cores, noting `kodecs-srt`'s
  `Allows.antt` dependency on `kixel-ai/rattle#109` in
  [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md)).
- Keep thin Rust shells under `#![deny(unsafe_code)]` /
  `#[forbid(unsafe_code)]`, preserve `RefUnwindSafe` on public opaque handles,
  and keep offline `just rattle-package` builds green with no `snek` on `PATH`.
- Measure before/after production Rust LoC vs `.rt` LoC and `just bench`
  throughput in PR `## Validation`, confirming zero performance regressions.

## Related

- [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md)
- [kodecs-srt](/quest/m2/shrink-rust-shells/kodecs-srt.md)
- [kodecs-rtmp](/quest/m2/shrink-rust-shells/kodecs-rtmp.md)
- [klaw-models](/quest/m2/shrink-rust-shells/klaw-models.md)
- [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md)
