# [M] Add cargo-fuzz targets and regression replay for kodecs-mpegts

## Goal

Fuzz `kodecs-mpegts`'s demux, PSI/SI, PES/verbatim/SCTE-35, `mux_rate`, `step`,
`video`/`video_timing`, and `Schedule`/packet-writer surface under linear
memory/allocation caps with the `fuzz` feature, `examples/fuzz-seeds.rs`,
`.github/workflows/fuzz.yml` targets, and committed regression replay in
`just ci`, leaving MoQ-surface fuzzing in `moq-dev/moq`.

## Plan

Imported 2026-12-07 from [#220](https://github.com/moq-dev/kodecs/issues/220)
(the pure-TS half of `moq-dev/moq`'s `quest/m3/ts-verify/fuzz.md` from
[moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127)).

Match `kodecs-srt` and `kodecs-rtmp`'s fuzzing setup so `just fuzz` and
`just test` pick it up automatically:

- Expose the `fuzz` Cargo feature and add `kodecs-mpegts/examples/fuzz-seeds.rs`
  (invoked by `just fuzz`) to generate seeds covering SCTE-35, SI/EIT, MPTS,
  Opus, AC-3, fragmented PES, and broadcast stream patterns.
- Seed with real broadcast capture snippets (`kyrion_dirtystart.ts`,
  `kyrion_mpeg2av_ac3.ts`, etc.): keep compact seeds in
  `kodecs-mpegts/tests/data/` (which `just fuzz` passes to libFuzzer) or pin
  large captures in `inputs.txt` instead of committing large binaries to git.
- Add `kodecs-mpegts/fuzz/fuzz_targets/*.rs` covering demux, PSI/SI,
  PES/verbatim/SCTE-35, `mux_rate`, `step`, `video`/`video_timing`, and
  `Schedule`/packet writing under linear memory/allocation caps.
- Add regression tests replaying `kodecs-mpegts/fuzz/regressions/` under
  `just test` (and therefore `just ci`), and register the new target names in
  `.github/workflows/fuzz.yml`.

## Required

- [Extract kodecs-mpegts](/quest/m1/kodecs-mpegts/extract.md) - crate must exist in workspace

## Related

- [Consolidate ported kodecs-mpegts unit tests](/quest/m2/kodecs-mpegts/prune-tests.md) - finishes `#220`
