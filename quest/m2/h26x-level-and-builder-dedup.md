# [M] Share H.264/H.265 level tables and complete the parameter-set builders

## Goal

Move the level tables and lowest-level selection that `kodecs-vkvideo` and
`kodecs-vaapi` each hand-roll into `kodecs-h264` and `kodecs-h265`, and extend
the parameter-set builders so `kodecs-vkvideo` stops mutating, serializing, and
re-parsing what they build. No backend declares a different level than before.

Non-goals: breaking any published API (the core additions are additive);
changing hardware crate conventions (owned by
[align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Consolidate level-table and builder dedup as an `m2` quest.**

1. **Share level selection**:
   - `kodecs-h264/src/level.rt` and `kodecs-h265/src/decode/scope.rt` lack the
     sample-rate and bitrate limits selection needs, so add those columns (H.264
     Table A-1; H.265 Tables A.8 and A.9) with a lowest-level function, outside
     the `decode` feature for H.265.
   - Take the floor and the bitrate as caller choices, since the backends differ
     on purpose: `kodecs-vkvideo` has no floor and checks bitrate, while
     `kodecs-vaapi` floors H.264 at level 4 and ignores bitrate in both codecs
     because it can change while the SPS cannot.
   - Delete the copies in `kodecs-vkvideo/src/codec.rs`,
     `kodecs-vaapi/src/encode.rs`, and `kodecs-vaapi/src/encode/h265.rs`. First
     compare old and new selection over a sweep of sizes, rates, and bitrates,
     and keep VA-API's `level(320, 240, 30) == Some(Level::L4)` assertion.
2. **Complete the builders**: support arbitrary visible crop in
   `kodecs-h264::SpsBuilder` and rational framerates (`num`/`den`) in
   `kodecs-h265::{VpsBuilder, SpsBuilder}`, so `kodecs-vkvideo/src/codec.rs`
   stops appending fake `0xc0` bytes and re-parsing parameter sets and slice
   headers.
3. **Verification**: run `just rattle-prove` on Linux and commit refreshed
   `mir/` records, then `nix develop --command just ci`,
   `just semver kodecs-h264 kodecs-h265 kodecs-vaapi`, `just vkvideo`, and
   `just rattle-package kodecs-h264 kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just semver`, `just vkvideo`, and `just rattle-package`.

## Related

- [h264-h265-parser-oom-atomicity](/quest/m1/h264-h265-parser-oom-atomicity.md) - also extends `SpsBuilder`
- [vkvideo-alignment-and-h265-gate](/quest/m1/vkvideo-alignment-and-h265-gate.md) - `m1` fixes in the same `kodecs-vkvideo` files
