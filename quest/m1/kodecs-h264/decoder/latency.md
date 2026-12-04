# [L] Decode with no added latency: frames out at their last macroblock, slices decoded as their bytes arrive

## Goal

kodecs-h264's decoder adds no latency beyond what the stream requires. A frame is
returned as soon as its last macroblock is reconstructed and deblocked, without
waiting on output reordering, whenever the stream says no reordering is needed
(`max_num_reorder_frames` of 0 in the VUI, or picture order type 2). The
`Decoder` accepts part of an access unit (whole slices, or a slice's bytes so
far) and decodes every macroblock those bytes complete, so decoding overlaps
the network transfer instead of starting after it. `kodecs-h264-reference`'s
bench (`benches/decode.rs`) reports last-byte-to-picture latency against
OpenH264 and ffmpeg, on single-slice and many-slice live streams.

## Plan

- Parsing a partial slice must never read past the received bytes or guess:
  recommended, attempt each next macroblock on the bytes received, commit its
  state only once it decodes completely, and roll back and wait for more input
  when it runs out, so the entropy decoders need no suspend points
  mid-macroblock and a low-bitrate chunk holding several whole macroblocks
  decodes them at once. Emulation prevention bytes are removed incrementally.
- Bit-exact either way: feeding a stream in arbitrary byte-sized pieces must
  give the same frames as feeding whole access units, which the fuzz target
  checks by splitting its input at random.
- Paired with the encoder's [sub-frame pipeline](/quest/m2/kodecs-h264/pipeline.md),
  this lets a frame's first rows be decoded before its last rows are
  encoded; the pipeline quest measures that end-to-end number, since it lands
  after this one.

## Required

- [Main](/quest/m1/kodecs-h264/decoder/main.md) - CABAC, which a resumable decode loop must handle as well as CAVLC
- [Clips](/quest/m1/kodecs-h264/clips.md) - the single-slice and many-slice live streams it measures on
