# [S] Align unpublished hardware crate APIs before their 0.1.0 publishes

## Goal

Give the unpublished hardware video crates (`kodecs-vkvideo`,
`kodecs-mediacodec`, `kodecs-mediafoundation`, `kodecs-videotoolbox`) one set of
conventions while they can still break freely, before their `0.1.0` crates.io
publishes.

Non-goals: creating a speculative umbrella `kodecs-hw` wrapper crate (explicitly
rejected by `VISION.md`); touching any published crate, so this breaking PR
bumps none of them; deduplicating level tables and builders (owned by
[h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Align pre-0.1.0 hardware API and fuzz conventions as an `m2` quest.**

1. **Check crates.io first**: leave out any of the four crates already published.
2. **Standardize fuzz plumbing** across `kodecs-mediacodec` and
   `kodecs-mediafoundation` to match `kodecs-vkvideo`/`kodecs-videotoolbox`/
   `kodecs-v4l`/`kodecs-alsa` (`#[cfg(any(test, feature = "fuzz"))]` +
   `examples/fuzz-seeds.rs` + `fuzz/regressions/README.md`).
3. **Use `kodecs_h265::Units`** instead of `kodecs_h264::split_annex_b` for H.265
   in `kodecs-videotoolbox/src/framing.rs` and
   `kodecs-mediafoundation/src/policy.rs`.
4. **Reconcile names and types**: `#![deny(unsafe_code)]`, encoded payload field
   name/type, `FrameRate`, timestamp type, and keyframe flag.
5. **Verification**: run `nix develop --command just ci` and each crate's
   hardware recipe.

## Hosts

- linux - run `just ci` and `just vkvideo`.
- macos - verify `kodecs-videotoolbox`.
- windows - verify `kodecs-mediafoundation`.

## Related

- [vkvideo-alignment-and-h265-gate](/quest/m1/vkvideo-alignment-and-h265-gate.md) - `m1` `kodecs-vkvideo` bounds and H.265 vendor gate
- [mediafoundation-uninit-ub](/quest/m1/mediafoundation-uninit-ub.md) - `m1` `kodecs-mediafoundation` UB fix
- [mediacodec-post-960-fixes](/quest/m1/mediacodec-post-960-fixes.md) - `m1` `kodecs-mediacodec` pre-publish fixes
