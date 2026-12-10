# [M] Add Nightly virtual-kernel ALSA, live RTMP/SRT interop, and SRT simulation/benches

## Goal

Verify `kodecs-alsa`, `kodecs-rtmp`, and `kodecs-srt` against real Linux
virtual audio devices and real wire peers (`ffmpeg` and `srt-live-transmit`) in
Nightly, and add stateful SRT simulation tests and `swole` benchmarks so
protocol optimizations can be measured and proven safe.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Run virtual-kernel (`snd-dummy`/`snd-aloop`) and live peer interop tests
  in Nightly, keeping `just ci` fast and self-contained.

Implementation:

- **Virtual-kernel ALSA (`just alsa` + Nightly job)**:
  - Mirror `just v4l2` / `vivid`: load kernel `snd-dummy` and `snd-aloop` in
    Nightly (`sudo modprobe -a snd-dummy snd-aloop`) and add
    `#[ignore = "requires snd-aloop"]`
    tests exercising real playback/capture loopback, `Card`/`Ctl`/`DeviceIter`
    enumeration, `HwParams`/`SwParams` negotiation, `poll::Descriptors`, xrun
    recovery (`recover`/`try_recover`), and `htstamp` timestamps.
- **Live RTMP and SRT interop (`just interop` + Nightly job)**:
  - `kodecs-rtmp`: test `ServerSession` (receiving from `ffmpeg -f flv`,
    serving to `ffmpeg -i`) and `ClientSession` (publishing to and playing from
    `ffmpeg -listen 1`), covering Enhanced RTMP, multi-chunk frames, extended
    timestamps, and rejection flows.
  - `kodecs-srt`: test caller and listener in both directions against
    `srt-live-transmit` (libsrt) and `ffmpeg` (plain and AES-128/192/256 with
    forced key rotation, loopback packet loss, IPv4 and IPv6, StreamID ACLs,
    and rejection reasons).
- **Stateful `kodecs-srt` simulation and `swole` benchmarks**:
  - Upgrade `kodecs-srt/src/tests/simulator.rs` to assert `assert_bounded()`,
    wire round-trip equality, packet conservation, and NAK <= MSS on every step
    under Gilbert-Elliott burst loss, reordering, duplication, multi-packet
    messages, multiple key rotations + old-KM replay, simultaneous 31-bit
    `SeqNumber` and 32-bit `TimeStamp` rollover, clock drift, and
    `buffer_available == 0` recovery.
  - Add `kodecs-srt/benches/` (`swole`) covering `Packet::parse`/`serialize`,
    AES-CTR encrypt/decrypt throughput, `ReceiveBuffer`/`SendBuffer` at high
    bitrate (0% and 2% loss), and `MultiplexListener` demux scaling; also add
    missing `ChunkSerializer` / `Handshake` / session media-frame throughput
    benches to `kodecs-rtmp/benches/`.

## Hosts

- linux - virtual ALSA kernel modules (`snd-dummy`/`snd-aloop`) require Linux

## Required

- [ALSA hardening](/quest/m1/kodecs-alsa-hardening.md) - fixes error overflow, poll flags, and `load_from` first
- [RTMP DoS and protocol](/quest/m1/kodecs-rtmp-dos-and-protocol.md) - fixes wire bugs before live FFmpeg interop
- [SRT DoS and correctness](/quest/m1/kodecs-srt-dos-and-correctness.md) - fixes state-machine, clock, and RNG determinism before simulation and interop
