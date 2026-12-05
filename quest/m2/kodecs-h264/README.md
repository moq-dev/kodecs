# The real-time encoder

## Goal

kodecs-h264 encodes camera and screen video for live streaming with less latency
than x264 `--tune zerolatency` and OpenH264 at equal or better speed and
compression: no B-frames or lookahead, encoded bytes out before the frame
finishes, and steady frame sizes without keyframe spikes. Its own work, once
every child lands: settle the public API, an `Encoder` that takes NV12 or I420
frames and hands out encoded bytes as they become final, with bitrate and
keyframe requests applied at the next frame. Then present the maintainer with
whether moq-video should replace OpenH264's encoder with it, with the
[harness's](/kodecs-h264-reference/README.md) numbers.

## Plan

Where x264 and OpenH264 leave latency on the table, and what kodecs-h264 does
instead (recommended; each child owns its part):

- Whole frames out: x264 returns a frame's NAL units only once the whole frame
  is encoded, even with sliced threads. kodecs-h264 streams each macroblock row's
  bytes as soon as they are final ([pipeline](/quest/m2/kodecs-h264/pipeline.md)),
  which the decoder's [partial-slice input](/quest/m1/kodecs-h264/decoder/latency.md)
  consumes.
- Parallelism costs compression: without frame threads, x264 parallelizes a
  frame only by splitting it into slices, each of which loses prediction across
  its edges. kodecs-h264 runs analysis and reconstruction as a wavefront over
  macroblock rows inside one slice, with entropy coding trailing behind, so
  every core works on the same frame and the slice count stays a packetization
  choice.
- Keyframe spikes: an IDR frame is several times a P frame's size, which
  either stalls a constrained link or forces a quality dip. kodecs-h264 uses intra
  refresh by default ([rate](/quest/m2/kodecs-h264/rate.md)).
- Screen content wastes work: the encoders analyze unchanged pixels as if they
  might have moved, and find scrolled or moved windows only by chance. kodecs-h264
  takes damage rectangles from the capturer and hashes blocks to find moves
  ([screen](/quest/m2/kodecs-h264/screen.md)).
- Input copies: kodecs-h264 reads NV12 and I420 planes in place with any stride.

A data point for the bar (2026-11-28): KyberFrog, built on Kyber, measured
25.8 ms for x264 `ultrafast` + `zerolatency` against 3.9 ms for NVENC on the same
clip. A CPU encoder approaching hardware latency at 1080p60 is the aim, reported
by the harness, not gated.

Rejected for now: long-term references with loss feedback (OpenH264 has
them, x264 doesn't). moq's relays fan one stream out to many subscribers, so
there is no single receiver to take feedback from; revisit with a one-to-one
consumer such as remote control.
