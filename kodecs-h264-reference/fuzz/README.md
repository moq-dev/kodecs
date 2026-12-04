# Fuzzing H.264 decoders differentially

One target, `differential`, decodes the stream with kodecs-h264's decoder and with FFmpeg, and
fails where both decode it, FFmpeg without error, and kodecs-h264's pictures differ, or where
kodecs-h264 panics. kodecs-h264 may refuse a stream FFmpeg decodes, as it errors on spec
violations FFmpeg decodes past. Its body is `kodecs_h264_reference::fuzz::differential`, whose
`tests/differential.rs` replays `../tests/data` (kodecs-h264's test streams, by symlink) and
`regressions/differential/`. The nightly Fuzz workflow runs it in the `.#reference` shell,
which binds libavcodec.

```bash
just fuzz differential -- -max_total_time=300
```

`../tests/data` seeds the corpus; libFuzzer writes what it discovers to `corpus/<target>/`,
which `.gitignore` keeps out of git. A failing input goes in `regressions/differential/`, which
`tests/differential.rs` replays.
