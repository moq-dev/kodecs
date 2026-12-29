# [S] Certify H.264 and H.265 DPB fixed storage with Rattle no_more

## Goal

Replace the small heap-backed `Vec` buffers in both `kodecs-h264/src/dpb.rt`
and `rattle/kodecs_h265/src/dpb.rt` (`MAX_FRAMES = 16`, `MAX_LIST = 32` /
`MAX_REFS = 16`) with bounded fixed storage and certify both DPB modules
`no_more` in `specs/Allows.antt`, closing
[#836](https://github.com/moq-dev/kodecs/issues/836).

Non-goals: changing the public Rust `kodecs_h264::dpb::Dpb<H>` or
`kodecs_h265::Dpb<H>` APIs, altering reference-marking or output-order
semantics, or rewriting syntax parsers to fixed storage.

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Cover both `kodecs-h264/src/dpb.rt` and `rattle/kodecs_h265/src/dpb.rt`
  in one gated `m2` quest waiting on
  [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121) because
  both DPBs share the exact same generic `Core` + concrete `Frame` fixed-storage
  blocker (recorded on
  [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121)) and
  keeping `#836` in `quest/` lets `quest unblocked` wake it automatically
  (rejected: leaving `#836` unlinked from `quest/`; fixing only H.264 DPB while
  leaving H.265 DPB allocating on the same pattern).

1. Once [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121)
   lands and `kodecs`'s `snek` pin carries the fix, replace internal and
   output `Vec` usage (`frames`, `st_curr_*`, `lt_*`, emitted slot lists, and
   reference lists) in:
   - `kodecs-h264/src/dpb.rt` (translating cleanly to `kodecs-h264/src/dpb.rs`),
     and
   - `rattle/kodecs_h265/src/dpb.rt` (translating cleanly to
     `rattle/kodecs_h265/src/dpb.rs`).
2. Extend `kodecs-h264/specs/Allows.antt` (added by
   [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md)
   in open PR [#821](https://github.com/moq-dev/kodecs/pull/821)) with `"dpb"`
   as `no_more`, and extend the existing `rattle/kodecs_h265/specs/Allows.antt`
   with `"dpb"` as `no_more` (preserving all of its existing `nal`, `poc`,
   `error`, and `parser` `no_more` entries). Update both crates' `README.md`
   trust-boundary notes.
3. Run `just rattle-prove` on Linux for both crates, commit refreshed `mir/`
   records, and verify `nix develop --command just ci`, `just rattle-package`,
   both crates' `klaw` history model tests, `kodecs-h264-harness` 99/99
   conformance, and `kodecs-vaapi` / `kodecs-nvenc` DPB tests.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Required

- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - creates `kodecs-h264/specs/Allows.antt` (in open PR `#821`) before this quest adds the `"dpb"` `no_more` entry

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121) (allow fixed-storage Rattle `Model`s to name concrete source types in generic `Core`) merged and shipped in a `snek` release pinned by `kodecs`; verify with `gh issue view 121 -R kixel-ai/rattle` and root `snek.toml`.

## Related

- [kodecs#821](https://github.com/moq-dev/kodecs/pull/821) - open PR certifying initial `no_more` Rattle cores and splitting out `#836`

## Closes

- [#836](https://github.com/moq-dev/kodecs/issues/836)
