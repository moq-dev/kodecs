# [S] Converge kodecs-mediafoundation onto shared hardware API convention and resolve session 0 (#1046)

## Goal

Align `kodecs-mediafoundation` onto the converged `kodecs` hardware video API
convention (clean `0.2.0` break with zero compat shims, per `VISION.md`) and
resolve `#1046` (NVIDIA Media Foundation encoder failing to activate in
Windows session 0 / SSH / Windows services):
1. **Converged hardware video API convention**:
   - Async `submit` / `receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Encoded>>` /
     `flush` flow (matching `kodecs-vaapi`, `kodecs-nvenc`, `kodecs-vkvideo`,
     `kodecs-videotoolbox`, and `kodecs-mediacodec`, avoiding mandatory
     per-frame `Bytes` allocations while callers can still `Bytes::from(vec)`).
   - `Encoded { timestamp: u64, keyframe: bool }` (plus `input` where returned
     for buffer reuse), `NonZeroU32` bitrate and dimensions, `FrameRate`,
     `keyframe: bool`, and `Range::{Limited, Full}` (replacing
     `Config::full_range: bool`).
   - Add a compile-time API shape test checking these method signatures and
     types so the hardware crates cannot drift apart again.
2. **Windows session 0 / NVIDIA activation (`#1046`)**:
   - Verify behavior from a real session 0 service/SSH run, document the
     signed-in-session requirement in `kodecs-mediafoundation/README.md` and
     hardware test docs, and decide/implement whether `open` reports skipped
     MFTs instead of silently falling through to another GPU or opaque
     `E_UNEXPECTED`.

Non-goals: introducing an umbrella `kodecs-hw` crate (`VISION.md`); or
rewriting COM FFI into Rattle (owned by
[mediafoundation-driver](/quest/m3/hw-rattle-drivers/mediafoundation-driver.md)).

## Plan

Decided 2027-01-02 (orchestrator, `/quest-plan` audit of `#1010` and `#1045`):

- ✅ **Fix the converged hardware video API convention now and land it per
  crate across the active async/pipeline quests (`videotoolbox` in `#1068`,
  `vkvideo` decode in `#1064`, `nvenc`/`vaapi`/`vkvideo` encode in
  `nvenc-vaapi-vkvideo-pipeline.md`, `mediacodec` in
  `mediacodec-async-and-simd-nv12.md`, and `mediafoundation` here), with a
  compile-time API shape test** (rejected: one 6-crate mega-PR colliding with
  in-flight hardware PRs; deferring published `vaapi`/`nvenc` convergence to
  `m3/hw-rattle-drivers/`).

1. **Adopt the converged API in `kodecs-mediafoundation` (`0.2.0` break, `!`)**:
   - Switch encode/decode to `submit` / `receive(&mut self, out: &mut Vec<u8>)
     -> Result<Option<Encoded>>` / `flush`, align `Color` / `Range::{Limited,
     Full}`, `FrameRate`, `NonZeroU32` bitrate/dimensions, and `keyframe: bool`.
   - Add a compile-time API-shape test in `kodecs-mediafoundation/tests/`
     pinning the shared signatures and types.
2. **Resolve `#1046` (Windows session 0 / NVIDIA activation)**:
   - Document the interactive-session requirement for NVIDIA MFTs in
     `kodecs-mediafoundation/README.md` and hardware test instructions.
   - Surface actionable diagnostics (or structured error detail) when all
     candidate MFTs fail activation in session 0 instead of an opaque
     `E_UNEXPECTED`, and document/record whether `open` skips unavailable MFTs
     on multi-GPU machines.
3. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-mediafoundation`,
     `just rattle-package kodecs-mediafoundation`, `x86_64-pc-windows-gnu`
     cross-check, and Windows live hardware tests (`--include-ignored`, noting
     any unavailable GPU/session tier per `AGENTS.md`).

## Hosts

- windows - run live MediaFoundation hardware tests and verify `#1046` session 0 behavior.
- linux - run `just ci`, `just miri kodecs-mediafoundation`, and `just rattle-package kodecs-mediafoundation`.

## Closes

- [#1046](https://github.com/moq-dev/kodecs/issues/1046)

## Related

- [alsa-and-mediafoundation-soundness-hardening](/quest/m1/alsa-and-mediafoundation-soundness-hardening.md) - `m1` MediaFoundation error-precedence and checked-math fixes
- [nvenc-vaapi-vkvideo-pipeline](/quest/m2/physics-limits/nvenc-vaapi-vkvideo-pipeline.md) - converges `nvenc`, `vaapi`, and `vkvideo` encode onto the same convention
- [mediacodec-async-and-simd-nv12](/quest/m2/physics-limits/mediacodec-async-and-simd-nv12.md) - converges `mediacodec` onto the same convention
- [videotoolbox-async-pipeline](/quest/m2/physics-limits/videotoolbox-async-pipeline.md) - converges `videotoolbox` onto the same convention
- [vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md) - converges `vkvideo` decode onto the same convention
