# [M] Add cargo-fuzz targets and regression replay for kodecs-mpegts

## Goal

Fuzz `kodecs-mpegts`'s demux, PSI/SI, PES/verbatim/SCTE-35, `mux_rate`, `step`,
`video`/`video_timing`, and `Schedule`/packet-writer surface under linear
memory/allocation caps with the `fuzz` feature, `examples/fuzz-seeds.rs`,
`.github/workflows/fuzz.yml` targets, and committed regression replay in
`just ci`, leaving MoQ-surface fuzzing in `moq-dev/moq`.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit), superseding the plan to fuzz
after consolidation: ✅ fuzz before 0.1.0 publishes (rejected: after
[consolidation](/quest/m2/kodecs-mpegts/consolidate.md)). The entry points take
bytes or simple calls, and a throwaway harness needed nothing from consolidation
and found a scheduler panic within 45 seeds.

Imported 2026-12-07 from [#220](https://github.com/moq-dev/kodecs/issues/220)
(the pure-TS half of `moq-dev/moq`'s `quest/m3/ts-verify/fuzz.md` from
[moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127)).

Match `kodecs-srt` and `kodecs-rtmp`'s fuzzing setup so `just fuzz` and
`just test` pick it up automatically:

- Expose the `fuzz` Cargo feature and add `kodecs-mpegts/examples/fuzz-seeds.rs`
  (invoked by `just fuzz`) to generate seeds covering SCTE-35, SI/EIT, MPTS,
  Opus, AC-3, fragmented PES, and broadcast stream patterns.
- Seed with compact real broadcast capture snippets (`kyrion_dirtystart.ts`,
  `kyrion_mpeg2av_ac3.ts`, etc.) under `kodecs-mpegts/src/fuzz/captures/` (via
  `include_bytes!`, matching `kodecs-srt` and `kodecs-rtmp`) or
  `kodecs-mpegts/tests/data/` (which `just fuzz` feeds directly to libFuzzer);
  do not add them to `inputs.txt`.
- Add `kodecs-mpegts/fuzz/fuzz_targets/mpegts_*.rs` (using an `mpegts_` prefix,
  matching `kodecs-srt`'s `srt_`, because `just fuzz` resolves bare target names
  workspace-wide and would otherwise collide with `stream`, `split`, `session`,
  or `differential`) covering demux, PSI/SI, PES/verbatim/SCTE-35, `mux_rate`,
  `step`, `video`/`video_timing`, and `Schedule`/packet writing under linear
  memory/allocation caps. Assert that work stays linear in the input too, by
  counting it: the Nightly only flags an input that runs for 10 seconds.
- Assert the same output whether input arrives whole or in random chunks, and that
  `Schedule` conserves every payload byte.
- Add regression tests replaying `kodecs-mpegts/fuzz/regressions/` under
  `just test` (and therefore `just ci`), and register the new target names in
  `.github/workflows/fuzz.yml`.

## Related

- [Consolidate ported kodecs-mpegts unit tests](/quest/m2/kodecs-mpegts/prune-tests.md) - finishes `#220`
