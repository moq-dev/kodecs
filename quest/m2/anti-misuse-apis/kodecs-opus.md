# [S] Separate Opus PLC from decode and type rates, channels, mappings, and gain

## Goal

Eliminate the `libopus`-inherited API footguns in `kodecs-opus` so passing an
empty slice to `decode` never silently synthesizes 120 ms of concealment, sample
rates / channel counts / multistream mappings / gain units are typed and
validated by construction, misaligned output buffers fail uniformly, and
infallible getters/setters no longer return `Result` or dead `Error` variants.

Non-goals: changing Opus bitstream compatibility or RFC 8251 bit-exactness;
adding multistream encoding or neural/ML Opus features (per `VISION.md`).

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Reject empty packets in `Decoder::decode`, `decode_float`, `decode_fec`,
  and `decode_fec_float` (`Error::InvalidPacket`) and add explicit
  `conceal(&mut self, pcm: &mut [i16])` / `conceal_float(&mut self, pcm: &mut [f32])`**
  that require `pcm.len()` to be an exact channel-aligned multiple of 2.5 ms up
  to 120 ms (matching `decode_fec`), and also reject partial-frame slices
  (`pcm.len() % channels != 0`) across `decode`, `decode_float`, `conceal`,
  `conceal_float`, `decode_fec`, and `decode_fec_float` (rejected: keeping
  `decode(&[], pcm)` and `decode_fec(&[], pcm)` overloaded with silent 120 ms
  clamping in `kodecs-opus/src/multistream.rt:35-38`).
- ✅ **Expose typed `SampleRate`, `Channels`, validated `Mapping`, and `Gain`
  newtype**: promote the 5-variant `SampleRate` (`Hz8000`, `Hz12000`, `Hz16000`,
  `Hz24000`, `Hz48000` with `TryFrom<u32>` and `hz(self) -> u32`), add
  `Channels::{Mono, Stereo}` for `Encoder::new`, make `Mapping`'s fields private
  with `Mapping::mono()`, `Mapping::stereo()`, and validated
  `Mapping::new(streams, coupled, table) -> Result<Self, Error>` + read-only
  accessors, and replace raw Q7.8 `i16` in `Decoder::set_gain` with a typed
  `Gain` (`Gain::ZERO`, `Gain::from_q7_8(i16)`, `Gain::q7_8(self) -> i16`,
  `Gain::from_db(f32) -> Result<Self, Error>`). Also add `Decoder::channels(&self) -> usize`
  and `Decoder::sample_rate(&self) -> SampleRate` (rejected: leaving raw `u32` /
  `u8` / public-field `Mapping` / raw Q7.8 `i16` with prose warnings).
- ✅ **Drop infallible `Result` wrappers and dead `Error` variants**: change
  `Decoder::{set_gain, reset}` and `Encoder::{bitrate, set_signal, set_dtx,
  in_dtx, lookahead, reset}` to return plain values/`()`, remove dead
  `Error::{Unimplemented, InvalidState}` (verified never constructed in public
  API), and take `NonZeroU32` in `Encoder::set_bitrate` (rejecting `> i32::MAX`
  with `Error::BadArg`, preserving libopus's 500..=750_000/ch clamping for
  bit-exact parity) (rejected: keeping C `opus_*_ctl` `Result` signatures).

### Implementation steps

1. **Rattle core (`kodecs-opus/src/multistream.rt`, `src/opus/player.rt`)**:
   - Update `capacity` in `kodecs-opus/src/multistream.rt` so `pcm % channels != 0`
     always returns `None`, and distinguish normal `decode` (nonempty `packet`
     required; oversized buffer >= packet allowed up to any aligned size) from
     exact-interval `conceal` and `fec` (requiring `available <= limit` and
     2.5 ms alignment, never silently clamping an oversized buffer to 120 ms).
   - Expose separate `conceal_floats` / `conceal_integers` entry points (or an
     explicit `Mode::{Decode, Conceal, Fec}` enum) in `src/opus/player.rt`,
     rejecting empty `packet` in `Mode::Decode` and `Mode::Fec` with
     `DecodeError::InvalidPacket`.
   - Run `just rattle-prove` on Linux and commit updated `kodecs-opus/mir/`
     records.

2. **Safe Rust shell (`kodecs-opus/src/safe/{mod,decoder,encoder,packet,error}.rs`)**:
   - Export `SampleRate`, `Channels`, `Gain`, and opaque validated `Mapping`
     (`mono`, `stereo`, `new`, `streams`, `coupled`, `channels`, `table`).
   - Update `Decoder::new(SampleRate, &Mapping)`, `Encoder::new(SampleRate, Channels, Application)`,
     and `packet::samples_per_frame(packet, SampleRate) -> Option<usize>`.
   - Add `Decoder::{conceal, conceal_float, channels, sample_rate}`, make
     `decode`/`decode_float` reject empty packets, make infallible setters/getters
     return plain values, and remove dead `Error::{Unimplemented, InvalidState}`.
   - Keep bit-exactness on all 12/12 RFC 8251 vectors and libopus 1.6.1 parity
     tests in `kodecs-opus-harness`.

3. **Workspace callers, docs, and verification**:
   - Update `kodecs-opus/examples/roundtrip.rs`, `kodecs-opus-harness/`
     (including `kodecs-opus-harness/fuzz/`), `demo/wasm/src/lib.rs`,
     `scripts/bench-size.sh`, `kodecs-opus/README.md`, root `README.md`, and
     `llms.txt`.
   - Use a `feat(kodecs-opus)!:` commit title (leaving `Cargo.toml` version to
     `release-plz`), and note the small 3-file follow-up migration in
     `moq-dev/moq` (`rs/moq-audio/src/{opus,decode/backend/libopus,encode/backend/libopus}.rs`)
     in the PR body.
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown`, `kodecs-opus-harness` vectors,
     and doctests) and `scripts/bench-size.sh --check`.

## Hosts

- linux - `just rattle-prove`, `just ci`, and `kodecs-opus-harness` run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
