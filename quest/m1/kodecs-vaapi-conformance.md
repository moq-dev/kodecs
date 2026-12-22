# [M] VA-API decode passes the ITU H.264 streams

## Goal

`just vaapi` decodes the in-scope ITU H.264 conformance streams on each GPU and
compares every picture with the reference. Known failures are listed by driver and
stream with a reason, and a stream that starts or stops failing on a listed driver
fails the test. A
`frame_num` gap no longer breaks the pictures after it.

## Plan

Measured 2026-12-21 on a Radeon 610M with Mesa 26.3.1: 96 of 99 streams were
bit-exact, in about 23 seconds. The three others:

- **MR4_TANDBERG_C** differs in 22 of 300 pictures, access units 122 to 143, each
  an exact copy of an earlier picture, with no VA error.
- **MR5_TANDBERG_C** first goes wrong at the same point. Our reference lists match
  the bit-exact software decoder's for every slice of both, and FFmpeg's VA-API
  path gets 175 of 300 wrong on this GPU, so Mesa or the GPU's firmware is the
  likely cause, unproven. Compare the picture parameters and run both on Intel
  before blaming the driver, and ask the maintainer before posting to Mesa.
- **CVFC1_Sony_C** hits the documented cropping limit.

Steps:

1. Fix `handle_frame_num_gap` in `kodecs-vaapi/src/decode.rs`, which never
   advances `prev_ref_pic_info.frame_num`. When a non-reference picture follows an
   allowed gap, the next picture invents the missing frames again and evicts a
   live reference. After the loop, set it to the last invented number, as
   `kodecs-h264/src/decode/decoder.rs` does. The reproduction was a five-picture
   stream that failed with "no short-term reference" while kodecs-h264 and FFmpeg
   decoded all five. Add such a stream as the regression test.
2. Add the suite as an ignored test, reading the streams `just fetch` already
   caches, so `just vaapi` runs it on every render node.
3. Correct the doc on `Decoder::flush`. It promises distorted pictures until the
   next IDR, but after a flush early in an x264 stream with B pictures, every later
   access unit returned an error.

## Hosts

- linux - an Intel or AMD GPU

## Related

- [Nightly VA-API tests](/quest/m1/nightly-vaapi.md) - runs this suite on a schedule
- [H.264 loss recovery](/quest/m1/kodecs-h264/decoder/recovery.md) - the same gap handling in the software decoder
- [#379](https://github.com/moq-dev/kodecs/issues/379) - an open Intel H.265 encoder regression
