# [S] Bound kodecs-mp4 Repair pending metadata and Indexer allocations

## Goal

Close two peer/file-triggered unbounded-memory bugs in `kodecs-mp4`—`Repair`'s
unbounded `Recovery::pending` buffer across consecutive `free { moov }` boxes
and `Indexer`'s unbounded infallible fragment/media/track vectors—move
`inspect.rs`'s manual `tkhd` parser into `metadata.rt`, and add crate-root
`#![deny(unsafe_code)]` to `kodecs-mp4/src/lib.rs`.

Non-goals: tightening `no_more` entries in `kodecs-mp4/specs/Allows.antt`
(tracked in
[mpegts-oom-error-and-allows-tightening](/quest/m2/rattle-advanced-features/mpegts-oom-error-and-allows-tightening.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Keep peer/file-triggered unbounded-memory fixes (`Repair` and `Indexer`)
  in `m1` while keeping general `Allows.antt` tightening in `m2` (rejected:
  deferring `Limits::metadata` bypass in `Repair` to `m2`).

1. **Bound aggregate `Recovery::pending` bytes in `kodecs-mp4/src/repair.rt:49, 75, 163-167`**:
   - Currently `bounded(MOOV, size, self.file.limits)` checks only each
     individual `free { moov }` box, allowing $N$ consecutive update boxes
     before the first `moof` to buffer $N \times \text{limits.metadata}$ bytes
     in `self.pending`.
   - Track cumulative pending bytes across `self.pending` against
     `self.file.limits.metadata` (failing with the existing limit error when
     exceeded) and add an adversarial multi-`free { moov }` test in
     `kodecs-mp4/tests/model/recording.rs`.
2. **Bound `Indexer` allocations in `kodecs-mp4/src/mp4.rs:344-430`**:
   - Enforce an explicit bound on top-level box / fragment / media span /
     track counts (using `Limits`, with fallible `try_reserve` or by moving
     `Indexer` state into Rattle under `fallible_allocations`) so a sparse or
     crafted file with millions of 8-byte `moof`/`mdat` headers returns a
     typed error instead of aborting on OOM.
   - Add an adversarial test in `kodecs-mp4/tests/model/index.rs`.
3. **Deduplicate `tkhd_layout` and add crate-root `#![deny(unsafe_code)]`**:
   - Move manual `tkhd` version/volume/matrix byte parsing out of
     `kodecs-mp4/src/inspect.rs:14-42` into `kodecs-mp4/src/metadata.rt`.
   - Add `#![deny(unsafe_code)]` at the top of `kodecs-mp4/src/lib.rs`
     (matching all other pure Rattle crates).
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-mp4/mir/`
     records.
   - Run `nix develop --command just ci`, `just semver kodecs-mp4`, and
     `just rattle-package kodecs-mp4`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, and `just rattle-package`.

## Related

- [mpegts-oom-error-and-allows-tightening](/quest/m2/rattle-advanced-features/mpegts-oom-error-and-allows-tightening.md) - `m2` `Allows.antt` `no_more` tightening for `kodecs-mp4`
