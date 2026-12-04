# Fuzzing H.264 decoders differentially

One target, `differential`, decodes the stream with a candidate decoder and with FFmpeg, and
fails where FFmpeg decodes it without error and the candidate's pictures differ. Its body is
`kodecs_h264_reference::fuzz::differential`, whose `tests/differential.rs` replays
`../tests/data` (kodecs-h264's test streams, by symlink) and `regressions/differential/`. The
candidate is OpenH264 until kodecs-h264 decodes, so it finds OpenH264's differences from FFmpeg
for now, and stays out of the nightly Fuzz workflow. It loads OpenH264 from the `.#reference` shell's
`KODECS_OPENH264` and fails without it.

```bash
just fuzz differential -- -max_total_time=300
```

`../tests/data` seeds the corpus; libFuzzer writes what it discovers to `corpus/<target>/`,
which `.gitignore` keeps out of git. A failing input goes in `regressions/differential/`, which
`tests/differential.rs` replays.
