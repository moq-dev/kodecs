# [S] Enforce H.265 §7.4.3.2.1 PCM coding block size bounds in Sps::parse

## Goal

`Sps::parse` in the graduated native Rattle `kodecs-h265` rejects PCM coding
block sizes outside ITU-T H.265 §7.4.3.2.1
(`min(MinCbLog2SizeY, 5) <= Log2MinIpcmCbSizeY <= min(CtbLog2SizeY, 5)` and
`Log2MaxIpcmCbSizeY <= min(CtbLog2SizeY, 5)`) while still accepting legal 32×32
PCM when `MinCbLog2SizeY == 6`, with zero public API changes.

Non-goal: touching the handwritten `kodecs-h265` before graduation.

## Plan

Decided 2026-12-25 (`/quest-import` triage of
[#559](https://github.com/moq-dev/kodecs/issues/559)):

- ✅ Fix it in its own quest after graduation, so the handwritten parser keeps
  zero drift against `rattle2` (which tracks `sps.rs` by hash) until the swap
  (rejected: closing #559 from
  [the graduation quest](/quest/m2/kodecs-h265-rattle.md), which would leave it
  unfixed; fixing the handwritten parser now, which breaks the freeze; leaving
  #559 as a "file later" note, which nothing owns).

The parser reads `log2_min_pcm_luma_coding_block_size_minus3` and
`log2_diff_max_min_pcm_luma_coding_block_size` with `read_ue_max(2)` each and
never compares them with the `MinCbLog2SizeY` / `CtbLog2SizeY` it already
computed (`kodecs-h265/src/sps.rs:642-643` and `:579-580`; the port at
`rattle/kodecs_h265/src/sps.rt:196-197` in `rattle2` matches).
`kodecs-vaapi/src/decode/h265.rs:789-790` passes the sizes on to the driver.

1. In the graduated SPS parser, reject out-of-range sizes with the existing
   invalid-field error right after reading them. Keep the `min(.., 5)` on the
   lower bound: comparing against `MinCbLog2SizeY` alone would reject every
   legal PCM stream with 64×64 minimum coding blocks.
2. State the bounds as a Rattle postcondition of a successful parse.
3. Extend the SPS tests (`kodecs-h265/src/tests.rs:481` today) with a minimum
   below and above its range, a maximum above its range, and the legal
   `MinCbLog2SizeY = 6`, `Log2MinIpcmCbSizeY = Log2MaxIpcmCbSizeY = 5`.
4. Verify with `nix develop --command just ci` and `just reference`.

## Hosts

- linux - `just ci`, `just reference`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - freezes handwritten kodecs-h265 at zero drift until native Rattle graduation lands

## Closes

- [#559](https://github.com/moq-dev/kodecs/issues/559)
