# [M] Vectorize the H.264 encoder's cost search

## Goal

One core of the x86_64 bench host encodes 720p30 at 3 Mbps in real time (33 ms a
picture) with room to spare, and gets 1080p30 as close as the kernels allow,
without a visible quality loss at the same bitrate on the harness clips.

## Plan

`satd4x4` (`kodecs-h264/src/encode/transform.rs`) takes 57% of encode time. Land
each step separately, measured, in this order. The first three were prototyped on
2026-12-21:

1. **Byte-identical, about 25% faster.** Compute SATD over 16-wide strips the
   compiler vectorizes, and call the decoder's `chroma_padded` in place of the
   scalar `chroma` (`encode/macroblock/inter.rs`).
2. **About 10% faster again, PSNR up 0.1 to 0.6 dB at the same bitrate.** Use SAD
   straight from the reference picture for the whole-sample search. Today each
   candidate is copied and then scored with SATD.
3. **5 to 15% faster, within 0.03 dB.** Skip the 4x4 intra search when inter
   already clearly beats 16x16 intra.
4. SIMD for SATD, SAD, and quantization, following the decoder's rule: value-level
   `#[target_feature]` intrinsics on arrays, each tested bit for bit against its
   scalar twin, with no new raw-pointer contracts outside `mc.rs`.
5. A cheaper 4x4 intra mode choice, which dominates 1080p IDR pictures (80 to 105
   ms), and avoiding a full recode of the picture on a rate-control retry.

Re-profile after each step. Report encode time and PSNR for camera and screen
clips at 720p and 1080p through `just compression`, and keep every encoder
reconstruction check passing. Report the remaining profile and gap to 1080p30 at
the end instead of trading away more quality.

## Hosts

- linux - x86_64 AVX2 kernels and the FFmpeg and OpenH264 checks
- macos - arm64 NEON kernels

## Related

- [Row threads](/quest/m1/kodecs-h264/encoder/row-threads.md) - independent, and edits the same macroblock loop
