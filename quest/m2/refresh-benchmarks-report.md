# [XS] Refresh BENCHMARKS.md after H.264 Rattle port and audio footprint fixes

## Goal

Regenerate `BENCHMARKS.md` on Linux via `nix develop --command just bench-report`
once the `kodecs-h264` native Rattle port, AAC/AEC/Opus footprint cleanups, and
expanded audio/WASM size probes have all landed, replacing the stale `894d2e3f`
snapshot with an accurate post-Rattle baseline and removing the staleness caveat
in `README.md`.

Non-goals: changing codec algorithms or tuning benchmarks in this PR (use the
refreshed numbers to choose any targeted post-Rattle speed or BD-rate quests
afterward); running `just bench-report` in CI or Nightly.

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Sequence `BENCHMARKS.md` regeneration directly behind the `kodecs-h264`
  Wave 3 Rattle port, AAC/AEC/Opus footprint fixes, and expanded `bench-size`
  probes so `BENCHMARKS.md` is regenerated once on the true post-Rattle
  baseline, and defer any further H.264 speed/BD-rate tuning quests until those
  measured post-Rattle numbers are in hand (rejected: regenerating
  `BENCHMARKS.md` mid-port while H.264 and audio sizes are still moving;
  planning blind H.264 tuning quests against stale `894d2e3f` numbers).

1. From a clean Linux checkout after all required quests land, run
   `nix develop --command just bench-report` on a dedicated Linux host with
   PMU/reference tools (`.#bench` / `.#reference` shells).
2. Review the generated `BENCHMARKS.md` tables (H.264 compression BD-rate,
   H.264 1/2/4/8-thread encode speed, H.264 decode timing vs FFmpeg/OpenH264,
   Opus timing vs libopus 1.6.1 scalar/SIMD, Opus 12/12 RFC 8251 correctness,
   and stripped native + `wasm32 +simd128` sizes across H.264, Opus, AAC, and
   AEC) for any unexpected regression; if a real regression appears, file a
   concrete follow-up issue/quest rather than hiding it.
3. Update `README.md`'s `Development` section and the benchmark description in
   `llms.txt` to remove the obsolete `894d2e3f` staleness disclaimer and describe
   the refreshed snapshot accurately.
4. Verify `nix develop --command just ci` passes cleanly.

## Hosts

- linux - run `nix develop --command just bench-report` and `just ci`.

## Required

- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - completes the native-Rattle H.264 decoder before recording timing
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - completes the native-Rattle H.264 encoder before recording speed and BD-rate
- [decode and i16 fast paths](/quest/m2/opus-perf-parity/decode-and-i16-fast-paths.md) - completes native-Rattle Opus decode and i16 speedups before recording timing
- [CELT rotation, FFT, and PVQ](/quest/m2/opus-perf-parity/celt-rotation-fft-and-pvq.md) - completes native-Rattle CELT encode/decode speedups before recording timing
- [SILK encode DSP and NSQ](/quest/m2/opus-perf-parity/silk-encode-dsp-and-nsq.md) - completes native-Rattle SILK/Hybrid encode speedups before recording timing
