# [S] Pick kodecs-yuv's cheaper resize pass order from the aspect ratio

## Goal

Choose horizontal-first or vertical-first resizing in `kodecs-yuv` by cost, so
extreme aspect changes such as `65536x1 -> 1x65536` (`4.3B` operations today)
stay cheap, while keeping exact flat areas and `<= 1` level accuracy.

Non-goals: new filters (owned by
[yuv-mitchell-and-lanczos3-filters](/quest/m2/yuv-mitchell-and-lanczos3-filters.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Plan `kodecs-yuv` aspect-aware pass ordering and x86-64/WASM baselines as
  an `m2` quest.**

1. In `kodecs-yuv/src/resize.rs`, go horizontal-first when
   `src.width * dst.height > dst.width * src.height`, widening each side to `u64`
   before multiplying: sides reach 65536, so `usize` wraps to zero on wasm32 for
   exactly the case above and picks the expensive order.
2. Test both orientations of that case, on wasm32 as well as 64-bit, asserting
   the order chosen.
3. Record x86-64 and WASM `benches/scale.rs` before/after numbers in PR
   `## Validation`.
4. Run `nix develop --command just ci`, `just semver kodecs-yuv`, and
   `just rattle-package kodecs-yuv`, plus `just rattle-prove` if `.rt` changed.

## Hosts

- linux - run x86-64 and WASM `kodecs-yuv` benches, `just ci`, `just semver`, and `just rattle-package`.
