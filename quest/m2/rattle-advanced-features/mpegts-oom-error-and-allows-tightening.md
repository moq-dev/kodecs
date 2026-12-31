# [S] Replace kodecs-mpegts exhausted() aborts with Error::OutOfMemory and tighten MP4/RTSP Allows.antt

## Goal

Stop `kodecs-mpegts`'s Rust shell from aborting the process via
`std::alloc::handle_alloc_error` when its proven Rattle core reports
`OutOfMemory` / `Refused::Full`, and tighten `kodecs-mp4/specs/Allows.antt` and
`kodecs-rtsp/specs/Allows.antt` to lock pure zero-allocation wire/header
parsers to `no_more`.

Non-goals: claiming full process-wide OOM safety for `kodecs-mpegts` while its
Rust shell still performs ordinary `Vec` growth (shrinking the shell lives in
[kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md)); breaking
`kodecs-mpegts` public semver (`kodecs_mpegts::Error` is already
`#[non_exhaustive]`).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Move `kodecs-mpegts` `Error::OutOfMemory` conversion and `kodecs-mp4`/
  `kodecs-rtsp` `Allows.antt` `no_more` tightening to `m2` (matching
  `quest/m1/README.md`'s placement of general OOM hardening and Rattle proof
  tightening in `m2`), while documenting honestly that ordinary Rust-shell
  `Vec` growth in `kodecs-mpegts` still aborts until the shell shrinks
  (rejected: bundling OOM conversion with `m1` parser bug fixes; overclaiming
  full OOM safety in docs).

1. **Propagate Rattle OOM in `kodecs-mpegts` (`kodecs-mpegts/src/error.rs:138-140`)**:
   - Add an `OutOfMemory` variant to `#[non_exhaustive] pub enum Error`.
   - Delete `exhausted()` (`std::alloc::handle_alloc_error`) and propagate
     `Error::OutOfMemory` cleanly from `demux/programs.rs:249`, `psi.rs:35`,
     `video.rs:23`, and `schedule.rs:145, 756, 913, 965, 1029, 1184`.
   - Document in `kodecs-mpegts/README.md` that Rattle-core allocations fail
     with `Error::OutOfMemory` while remaining Rust-shell `Vec` growth still
     aborts on OOM.
2. **Tighten `no_more` allowances in `kodecs-mp4` and `kodecs-rtsp`**:
   - In `kodecs-mp4/specs/Allows.antt`, lock zero-allocation parser functions
     in `wire.rt`, `metadata.rt`, `entry.rt`, `table.rt`, `sample.rt`, and
     `text.rt` to `no_more` (currently only 8 helpers are locked).
   - In `kodecs-rtsp/specs/Allows.antt` (currently blanket `[("",
     fallible_allocations)]`), lock pure zero-allocation helpers (`wire::clean`,
     `wire::token`, `wire::decimal`, `rtp::unpad`, `video::header`,
     `video::recovery`, `audio::opus` validation) to `no_more`.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records for
     `kodecs-mp4` and `kodecs-rtsp`.
   - Run `nix develop --command just ci`, `just semver kodecs-mpegts
     kodecs-mp4 kodecs-rtsp`, and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, and `just rattle-package`.

## Related

- [kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md) - shrinks `kodecs-mpegts`'s Rust shell into Rattle
- [mp4-repair-and-indexer-memory-bounds](/quest/m1/mp4-repair-and-indexer-memory-bounds.md) - `m1` peer/file-triggered `kodecs-mp4` bounds
