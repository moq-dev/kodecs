# [M] Add 16-bit PCM Decoder::decode and Encoder::encode to kodecs-opus

## Goal

Add `i16` `Decoder::decode(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error>`
(with per-stream stateful `soft_clip`) and
`Encoder::encode(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error>`
(with 16-bit `lsb_depth` and a lazy conversion scratch buffer) matching scalar
libopus 1.6.1 bit for bit without regressing float performance or zero-alloc
decoding.

Non-goals: adding a public `opus_pcm_soft_clip` free function or
`OPUS_SET_LSB_DEPTH` setter, or changing `decode_float` / `encode_float`
semantics.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#346](https://github.com/moq-dev/kodecs/issues/346)): ✅ add
`Decoder::decode(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error>`
and `Encoder::encode(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error>`
directly (rejected: float-only API with caller-held soft-clip state and
`set_lsb_depth`; soft-clip toggle on `decode_float`), matching libopus 1.6.1's
`opus_multistream_decode` and `opus_encode`.

Consumer and use case (from [#346](https://github.com/moq-dev/kodecs/issues/346),
requested by an external user migrating off C libopus): a realtime WebRTC voice
server that decodes 48 kHz mono `OPUS_APPLICATION_VOIP` Opus streams to 16-bit
little-endian PCM for a downstream speech service (resampler, level/VAD
detectors, echo handling, and optional recordings) and re-encodes 20 ms 16-bit
PCM frames back to Opus, requiring bit-for-bit parity with scalar libopus
1.6.1's `opus_decode` (stateful `opus_pcm_soft_clip`) and `opus_encode` (16-bit
`lsb_depth` affecting tonality noise floor, silence detection, and SILK/hybrid
mode selection) for existing fixtures and production behavior.

- **16-bit decoding (`Decoder::decode`)**:
  - Restore libopus 1.6.1's `opus_pcm_soft_clip` (previously removed as unused
    in [moq-dev/kodecs#157](https://github.com/moq-dev/kodecs/pull/157), commit
    `d343223d` `kodecs-opus/src/safe/soft_clip.rs`) and `FLOAT2INT16`
    conversion matching scalar libopus bit for bit (using `safe::math::float2int`
    ties-to-even rounding and clamping to `i16::MIN..=i16::MAX`).
  - Carry per-stream `soft_clip` state (`[f32; 2]` for mono/coupled channels)
    on `Stream` (`kodecs-opus/src/safe/decoder.rs`):
    - Apply `soft_clip` on `Decoder::decode` for received packets
      (`!packet.is_empty()`, including 0- or 1-byte DTX frames, which go through
      the packet path rather than PLC) before converting to `i16`.
    - Preserve `soft_clip` state untouched across lost-packet PLC
      (`packet.is_empty()`), on both `Decoder::decode` and `Decoder::decode_float`.
    - Clear `soft_clip` state on `Decoder::reset` (`Stream::reset`) and on a
      received (non-empty) `Decoder::decode_float` call, matching libopus's
      `opus_decode_native`.
  - Keep decoding strictly allocation-free by factoring `decode_streams` in
    `kodecs-opus/src/safe/multistream.rs` generically over `f32` and `i16`
    outputs using the existing `self.scratch: Vec<f32>`. Extend
    `kodecs-opus/tests/alloc.rs` to assert zero allocations for `Decoder::decode`
    (first packet, varying frame sizes up to 120 ms, multistream, and PLC).
- **16-bit encoding (`Encoder::encode`)**:
  - Parameterize `lsb_depth` across `Encoder::encode_native`,
    `is_digital_silence`, `Tonality::run`, and `celt.set_lsb_depth` in
    `kodecs-opus/src/safe/encoder/mod.rs`: pass `16` from `Encoder::encode` and
    keep `24` (`LSB_DEPTH`) from `Encoder::encode_float`.
  - Store a lazily allocated `Vec<f32>` conversion scratch buffer on `Encoder`
    so float-only callers pay zero extra memory or stack space (staying aligned
    with `/quest/m1/kodecs-opus-heap-buffers.md`), resizing on `Encoder::encode`
    to convert interleaved `i16` samples by `f32::from(s) * (1.0 / 32768.0)` as
    libopus's `opus_encode` does.
- **Bit-for-bit differential verification (`kodecs-opus-harness`)**:
  - Bind `opus_multistream_decode` and `opus_encode` in
    `kodecs-opus-harness/src/libopus.rs`.
  - Verify `kodecs_opus::Decoder::decode` and `kodecs_opus::Encoder::encode`
    match scalar libopus 1.6.1 bit for bit across:
    - Opus test vectors and mono, stereo, and multistream packets across all
      modes, bandwidths, and frame sizes.
    - Loud signals exceeding full scale (such as a full-scale square wave coded
      as CELT) exercising `soft_clip`, curve continuation across packets,
      preservation across PLC, and clearing on `reset` and `decode_float`.
    - Quiet 16-bit speech/signals where `lsb_depth = 16` diverges from `24`
      (digital-silence threshold and SILK vs hybrid mode choices).
  - Run `nix develop --command just ci`.

## Closes

- [#346](https://github.com/moq-dev/kodecs/issues/346)

## Related

- [Move kodecs-opus's large internal buffers to heap-initialized storage](/quest/m1/kodecs-opus-heap-buffers.md) - coordinates `Encoder` stack/heap layout with the lazy `i16` conversion scratch buffer
