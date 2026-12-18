# [S] Bound kodecs-vaapi's Intel iHD H.264 VBR burst rate on still-to-busy transitions

## Goal

Bound `kodecs-vaapi`'s Intel iHD H.264 VBR burst rate on still-to-busy
transitions (evaluating `VAEncMiscParameterTypeMaxFrameSize` first and falling
back to `target_percentage = 90` if `MaxFrameSize` does not bound iHD bursts
cleanly), update `RateControl` docs, and cover it with a `just vaapi` hardware
regression test.

Non-goals: changing AMD `radeonsi`'s `RateControl::Constant` (`VA_RC_CBR`) path,
switching iHD to `VA_RC_CBR` or `VA_RC_QVBR`, or altering H.265 rate control
(which already stays within the bound on iHD).

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#341](https://github.com/moq-dev/kodecs/issues/341)): ✅ evaluate
`VAEncMiscParameterTypeMaxFrameSize` first to avoid the ~8% busy-scene mean
bitrate drop of `target_percentage = 90`, and fall back to
`target_percentage = 90` for H.264 under `RateControl::Variable` if
`MaxFrameSize` does not cleanly hold iHD bursts under the bitrate bound without
regressing quality or existing hardware tests.

Downstream context: [moq-dev/moq#11843](https://github.com/moq-dev/moq/issues/11843)
(`moq-video`'s `a_still_scene_turning_busy_holds_the_bitrate` at 640x360,
2 Mbit/s, 2.6 Mbit/s worst one-second window) peaks at 2.77 Mbit/s on Intel iHD
H.264 VBR while H.265 stays at 2.55 Mbit/s. On iHD, `HRD_FRAMES`,
`RATE_CONTROL_WINDOW_MS`, and `rc_flags.frame_tolerance_mode` 0/1 produced
byte-identical H.264 output, and `frame_tolerance_mode = 2` broke QP ceilings
and H.265 buffer mapping.

- **Evaluate `VAEncMiscParameterTypeMaxFrameSize` on Intel iHD first**:
  - `VAEncMiscParameterTypeMaxFrameSize` is already in
    `kodecs-vaapi/src/bindings/libva.rs`, but `VAEncMiscParameterBufferMaxFrameSize`
    (and `VAConfigAttribValMaxFrameSize` if probing driver support) are not yet
    listed in `types=(...)` in `kodecs-vaapi/bindgen.sh`. Add them, regenerate
    `kodecs-vaapi/src/bindings/libva.rs`, and wrap `MaxFrameSize` in
    `EncMiscParameter` (`kodecs-vaapi/src/buffer.rs`).
  - Measure on an Intel iHD render node across a still-to-busy transition
    (640x360 @ 2 Mbit/s, 30 fps) and steady calm/busy scenes, mid-stream bitrate
    changes, and QP-floor/ceiling tests (`just vaapi`): check whether
    `MaxFrameSize` holds the worst one-second H.264 window cleanly under 2.6
    Mbit/s without dropping busy-scene mean bitrate or hurting IDR quality.
  - If iHD ignores `MaxFrameSize`, rejects it, or degrades quality/tests, drop
    the `bindgen` and `EncMiscParameter` additions and apply
    `target_percentage = 90` for H.264 under `RateControl::Variable` in
    `kodecs-vaapi/src/encode.rs` (`EncMiscParameterRateControl::new`, keeping
    `100` for H.265 and `RateControl::Constant`).
- **Update docs and add hardware regression test**:
  - Update the `RateControl` doc comments in `kodecs-vaapi/src/encode.rs` (lines
    156-176, which currently state `VA_RC_VBR` uses the bitrate as both target
    and peak) to match the chosen behavior and observed bounds.
  - Add a `#[ignore = "requires a VA-API render node"]` regression test in
    `kodecs-vaapi/src/encode.rs` modeling a still scene turning busy (640x360,
    2 Mbit/s, checking worst one-second window rate for both H.264 and H.265) so
    `just vaapi` catches future regressions directly in `kodecs`.
  - Verify `nix develop --command just ci` and `just vaapi` on Linux with an
    Intel iHD render node (and on AMD `radeonsi` if available; note any untested
    GPU family in the PR).

## Hosts

- linux - requires an Intel iHD VA-API render node to evaluate `VAEncMiscParameterTypeMaxFrameSize` vs `target_percentage = 90` and run `just vaapi`

## Closes

- [#341](https://github.com/moq-dev/kodecs/issues/341)
