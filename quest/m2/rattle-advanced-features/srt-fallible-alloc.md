# [S] Prove OOM-free kodecs-srt core with specs/Allows.antt (fallible_allocations)

## Goal

Add `kodecs-srt/specs/Allows.antt` certifying `fallible_allocations` across
`kodecs-srt`'s native-Rattle core so every dynamic allocation in `kodecs-srt` is
statically proven OOM-safe (matching `kodecs-mp4`, `kodecs-rtsp`, and
`kodecs-rtmp` from PR `#820`), closing
[#835](https://github.com/moq-dev/kodecs/issues/835).

Non-goals: changing `kodecs-srt`'s public Rust API or SRT wire behavior;
moving HaiCrypt AES crypto out of the thin Rust shell.

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Track [#835](https://github.com/moq-dev/kodecs/issues/835) as a gated
  `m2` quest waiting on
  [kixel-ai/rattle#109](https://github.com/kixel-ai/rattle/issues/109) so
  `quest unblocked` surfaces it automatically as soon as upstream Rattle
  exposes fallible bounded collection contracts (rejected: leaving `#835` only
  as an unlinked GitHub issue outside `quest/`).

1. Once [kixel-ai/rattle#109](https://github.com/kixel-ai/rattle/issues/109)
   lands and `kodecs`'s `snek` pin carries the updated Rattle stdlib, convert
   any remaining infallible collection/allocation calls in `kodecs-srt/src/*.rt`
   to fallible bounded operations returning clean OOM/capacity errors.
2. Add `kodecs-srt/specs/Allows.antt` with `("", fallible_allocations)` (and
   `no_more` on any pure packet/wire helpers where already allocation-free),
   and update `kodecs-srt/README.md` trust-boundary docs to state that Rattle
   MIR proves OOM-free execution for the `.rt` core.
3. Run `just rattle-prove` on Linux, commit refreshed `kodecs-srt/mir/`
   records, and verify `nix develop --command just ci`, `just rattle-package`,
   `klaw` state-machine models, fuzz replay, and `just interop` against
   `srt-live-transmit`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just interop`.

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#109](https://github.com/kixel-ai/rattle/issues/109) (expose fallible bounded collection operations to Rattle contracts) merged and shipped in a `snek` release pinned by `kodecs`; verify with `gh issue view 109 -R kixel-ai/rattle` and root `snek.toml`.

## Closes

- [#835](https://github.com/moq-dev/kodecs/issues/835)
