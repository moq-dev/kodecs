# [M] Certify kodecs-h264 core with fallible_allocations in specs/Allows.antt

## Goal

Move `kodecs-h264/specs/Allows.antt` off crate-root infallible `allocations`
(`("", allocations)`) to `("", fallible_allocations)` while keeping every
existing `no_more` hot-path allowance intact, eliminating `error::out_of_memory`
aborts so every dynamic allocation in `kodecs-h264`'s native Rattle core is
statically proven OOM-safe (matching `kodecs-h265`, `kodecs-mp4`,
`kodecs-mpegts`, `kodecs-rtmp`, `kodecs-rtsp`, and `kodecs-webrtc`).

Non-goals: weakening any existing `no_more` entry in
`kodecs-h264/specs/Allows.antt`; breaking `kodecs-h264` semver against
published `0.9.0` (`kodecs_h264::Error` is `#[non_exhaustive]` as of `#923`, so
adding an `OutOfMemory` variant or mapping to an existing variant is
non-breaking).

## Plan

Decided 2026-12-31 (maintainer, `/quest-plan` 24h audit):

- ✅ Certify `kodecs-h264` with `("", fallible_allocations)` in
  `specs/Allows.antt` (feasible on pinned `snek-v0.2.0`, as `kodecs-h265`
  already proved in `#904`) rather than leaving `kodecs-h264` on crate-root
  infallible `allocations` after retiring Verus (rejected: keeping infallible
  `allocations` in `kodecs-h264`).

1. **Convert allocating `.rt` modules to fallible allocations**:
   - Audit the allocating `.rt` modules in `kodecs-h264/src/` (`nal.rt`,
     `sps.rt`, `vui.rt`, `scaling.rt`, `slice.rt`, `write.rt`,
     `decode_picture.rt`, `decode_state.rt`, `encode_cabac.rt`,
     `encode_slice.rt`, plus `*_cases.rt` test drivers) and convert infallible
     `Vec` growth / `out_of_memory()` aborts to fallible allocation returning a
     typed error.
   - Delete `kodecs-h264/src/error.rt:37` (`out_of_memory()`) and remove
     `("error::out_of_memory", allocations)` from
     `kodecs-h264/specs/Allows.antt:74`.
   - Keep `kodecs-h264/specs/Allows.antt` at `("", fallible_allocations)` with
     every existing `no_more` entry preserved (and convert the `Debug` impl
     entries from `allocations` to `fallible_allocations` or `no_more` as
     required).
2. **Update thin Rust shell and docs**:
   - Propagate any new `Error::OutOfMemory` (or `Option`/`Result`) cleanly
     through `kodecs-h264`'s `#[forbid(unsafe_code)]` Rust shell without
     changing wire output or introducing panics.
   - Update `kodecs-h264/README.md` trust-boundary docs to reflect OOM-free
     `fallible_allocations` certification alongside `no_more` hot paths.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Run before/after `swole` decode/encode checks per `AGENTS.md` to confirm
     no speed regression.
   - Run `nix develop --command just ci`, `just semver kodecs-h264`,
     `just reference`, and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, `just reference`, and `just rattle-package`.

## Related

- [rattle-advanced-features](/quest/m2/rattle-advanced-features/README.md)
- [srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md) - sibling OOM-free certification quest for `kodecs-srt`
