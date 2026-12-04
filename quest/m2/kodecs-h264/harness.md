# [M] An encoder harness checks every stream and benchmarks latency, speed, and compression against x264 and OpenH264

## Goal

`just test` checks that every stream kodecs-h264 encodes decodes to the encoder's own
reconstruction, bit for bit, in kodecs-h264's decoder, ffmpeg, and OpenH264 (where it
supports the profile). `just bench` reports, per clip and preset, against x264
(`ultrafast`, `veryfast`, and `medium`, each with `--tune zerolatency`) and
OpenH264's encoder:

- latency: per frame, from input to first encoded byte and to last;
- speed: frames per second on one core and on all;
- compression: BD-rate by PSNR, SSIM, and VMAF.

It fails only when kodecs-h264 regresses against its own last run. Before kodecs-h264
encodes anything, it proves itself by running x264 and OpenH264 through it.

## Plan

- Clips: the raw camera and screen captures `just bench`'s decoder clips were encoded
  from (inputs `source-camera` and `source-screen` in `/inputs.txt`, 60 frames each at 1080p
  and 720p as y4m, made by `kodecs-h264-harness/clips/`) as raw input, plus screen content that stresses the
  [screen child](/quest/m2/kodecs-h264/screen.md): scrolling text, slide changes,
  an IDE, a game. Free to redistribute, fetched by URL and sha256.
- Compare at matched settings: no B-frames, no lookahead, one-frame VBV, same
  bitrate ladder. Report x264's sliced-threads mode separately, since it trades
  compression for latency.
- VMAF through libvmaf (BSD-2-Clause-Patent) in process, like the decoders.
- Use executed-instruction counts (swole's Valgrind counts) as the regression
  signal for speed, and fail on regressions as the
  [nightly benches](/quest/m1/bench-nightly.md) will; BD-rate is deterministic per build.
