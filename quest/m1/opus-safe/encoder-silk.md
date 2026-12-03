# [L] Port the libopus 1.6.1 SILK encoder to safe Rust

## Goal

`kodecs-opus`'s `#![forbid(unsafe_code)]` libopus 1.6.1 module tree includes a
complete, idiomatic safe-Rust port of libopus 1.6.1's float SILK encoder
(including VAD, DTX, stereo, resampler, LPC/LTP analysis, and noise shaping).
Verified in `kodecs-opus` tests over single-frame SILK durations (10, 20, 40,
and 60 ms, mono and stereo, NB/MB/WB, with and without DTX), its encoded
packets round-trip cleanly through `kodecs_opus::Decoder` (already bit-exact
to C libopus 1.6.1) within target bitrate, valid DTX signaling, and high
speech-band quality (SNR against input PCM). Byte-exact packet-for-packet
parity against C libopus 1.6.1's top-level `opus_encode_float` (which depends
on `opus_encoder.c` preprocessing, delay buffering, stereo width, and
bandwidth/bitrate selection) is verified in
[encoder](/quest/m1/opus-safe/encoder.md).

## Plan

- Port libopus 1.6.1's non-ML float SILK encode path (`silk/enc_API.c`,
  `silk/init_encoder.c`, `silk/control_codec.c`, `silk/control_SNR.c`,
  `silk/control_audio_bandwidth.c`, `silk/check_control_input.c`,
  `silk/VAD.c`, `silk/HP_variable_cutoff.c`, `silk/LP_variable_cutoff.c`,
  `silk/NSQ.c`, `silk/NSQ_del_dec.c`, `silk/NLSF_encode.c`,
  `silk/NLSF_del_dec_quant.c`, `silk/NLSF_VQ*.c`, `silk/A2NLSF.c`,
  `silk/process_NLSFs.c`, `silk/quant_LTP_gains.c`, `silk/VQ_WMat_EC.c`,
  `silk/encode_indices.c`, `silk/encode_pulses.c`, `silk/stereo_encode_pred.c`,
  `silk/stereo_find_predictor.c`, `silk/stereo_quant_pred.c`,
  `silk/stereo_LR_to_MS.c`, and `silk/float/*`), reusing the range encoder,
  resampler, and shared SILK primitives in `kodecs-opus/src/safe/silk/`. Skip ML/DNN paths (no
  DRED or neural features).
- Use owned structs and stack scratch buffers, preserving scalar C 1.6.1
  arithmetic and rounding so [encoder](/quest/m1/opus-safe/encoder.md) can
  match C 1.6.1 packet for packet once wired to `opus_encoder.c`.
- Verify inside `kodecs-opus` unit tests:
  - Round-trip single-frame SILK packets (10, 20, 40, 60 ms; mono and stereo;
    NB/MB/WB; active speech and silence with DTX enabled) through
    `kodecs_opus::Decoder` and check decoded SNR, frame duration, and DTX
    state transitions.
  - Unit-test SILK encode sub-stages (LPC/LTP analysis, NLSF quantization,
    NSQ, VAD, stereo LR-to-MS) directly.
  - Defer top-level `opus_encode_float` checks (DC rejection, delay buffer,
    stereo-width estimation, bandwidth/bitrate split, and hybrid mode) to
    [encoder](/quest/m1/opus-safe/encoder.md).

Public API: none. Wire: none.

## Required

- [Switch kodecs-opus decoding to the safe libopus 1.6.1 port](/quest/m1/opus-safe/decoder.md) - establishes the safe 1.6.1 decoder (bit-exact oracle for round-trip checks) and shared SILK primitives
