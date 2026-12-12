# [L] Encode P frames with explicit key-frame requests

## Goal

`kodecs-h264`'s `Encoder` codes P frames, so a stream holds key frames only
where the caller asks. `Encoder::encode` takes a per-frame key-frame request,
as WebCodecs' `VideoEncoder.encode(frame, { keyFrame })` does: the first frame
and each requested frame are IDR pictures, and every other frame is a P
picture predicted from the previous one. The encoder never inserts a key frame
of its own (no periodic IDR), so rust2's harness sees key frames exactly where
it requested them.

## Plan

- API: `encode(&mut self, frame: [PlaneRef<'_>; 3], key: bool, out: &mut Vec<u8>)`,
  with `key` ignored on the first frame, which is always IDR. A breaking 0.x
  change, noted in `MIGRATE.md`.
- Stream: Constrained Baseline as now, `num_ref_frames` 1 and
  `max_dec_frame_buffering` 1, sliding-window reference marking, P slices
  with `nal_ref_idc` nonzero so each is the next frame's reference, and
  `frame_num` reset at each IDR. The encoder keeps its reconstruction as the
  reference picture.
- Partitions and modes: P_Skip, P_L0_16x16, P_L0_16x8, P_L0_8x16, and P_8x8
  without sub-8x8 partitions, plus the existing intra modes in P slices;
  choose among them by SATD plus a lambda-weighted motion vector cost, not
  full rate-distortion optimization.
- Motion search: start from the predicted motion vector, the left, top, and
  top-right neighbors', and the co-located previous frame's; refine with a
  small diamond at integer pels, then half and quarter pels with the
  decoder's interpolation kernels; check P_Skip first and stop early when the
  cost stops improving. Live camera and screen content mostly holds still or
  pans, so the predictors carry most blocks. Keep motion vectors within the
  level's limits and the SPS's `log2_max_mv_length`.
- Clean room as for the rest of kodecs-h264: the spec, papers, and
  permissively licensed OpenH264 and edge264, never x264 or FFmpeg source.
  Closed [#203](https://github.com/moq-dev/kodecs/pull/203) started this
  work; reuse what fits.
- Harness: give `kodecs-h264-harness`'s encoder input a per-frame key-frame
  request, and let its `kodecs` adapter accept `intra: false`, so
  `kodecs-h264-reference`'s encode tests check P streams bit for bit in all
  three decoders on the camera and screen sources, and `just compression`
  reports kodecs-h264's P-frame BD-rate against x264 and OpenH264.
- Second check, in `just ci` without the reference shell: a `kodecs-h264`
  property test that encodes random frames (still, panning, and noise) with
  random key-frame requests, decodes with kodecs-h264's decoder, and checks
  the pictures equal the encoder's reconstruction and that IDR pictures sit
  exactly at the first and requested frames.

## Closes

- [#240](https://github.com/moq-dev/kodecs/issues/240)
