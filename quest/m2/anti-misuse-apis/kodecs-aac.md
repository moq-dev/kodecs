# [M] Unify kodecs-aac channel order, type ADTS headers, and split raw vs ADTS decoding

## Goal

Eliminate `kodecs-aac`'s three highest-impact misuse traps before `moq-dev/moq`
adopts it: silent speaker scrambling between `Decoder` (MPEG order) and
`Encoder` (WAVE order), the `Header.channels: u8` ISO-index vs `Config.channels: u8`
count homonym bug, and the `Decoder::from_adts(first)` first-frame-skip and
raw/ADTS framing mixup—plus typing `Encoder`'s 12 standard sample rates.

Non-goals: adding PCE encoding, 960-sample LD frames, or changing proven Rattle
MDCT/SBR/PS math.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Output standard WAVE/FFmpeg speaker order from the decoder for all
  numbered channel configurations (`1..=7, 11, 12`)** in `decoder.rs`'s output
  copy path, matching `Encoder`, FFmpeg, ALSA, PipeWire, and WebAudio with zero
  extra buffer copies, while distinguishing custom PCE streams (`channelConfiguration == 0`)
  explicitly via `Layout::Standard(SpeakerLayout)` vs `Layout::Program(ProgramLayout)`
  whose elements stay in PCE program order (rejected: keeping MPEG element order
  and documenting permutation tables in `README.md`/`llms.txt`; adding a runtime
  `ChannelOrder` toggle that forces every caller to remember to opt in to WAVE).
- ✅ **Replace `Header.channels: u8` with a typed `Header.channel_config: AdtsChannelConfig`**
  (`Program` for ISO index 0, or `Standard(SpeakerLayout)` for indices `1..=7`,
  where index `7` is 8-channel 7.1 front), so callers can never confuse the ISO
  configuration index with an output channel count (rejected: only renaming the
  raw `u8` field).
- ✅ **Split raw access-unit decoding (`Decoder`) from ADTS decoding (`AdtsDecoder`)
  and make ADTS probing explicitly read-only (`AdtsConfig::parse(first_frame)`)**:
  `Decoder::new(asc)` handles raw access units only (every packet outputs
  `frame_len()` samples; no `packet_len()` needed), while `AdtsConfig::parse(first_frame)`
  returns an inspectable config without constructing a decoder and
  `AdtsDecoder::new(config)` constructs the ADTS decoder infallibly—eliminating
  both the "did `from_adts(first)` consume `first`?" trap and raw-vs-ADTS frame
  mixups (rejected: keeping one `Decoder` with a hidden `adts: bool` flag).
- ✅ **Type `Encoder`'s 12 standard sample rates as `SampleRate` (`Hz8000`..`Hz96000`
  with `TryFrom<u32>` and `hz(self) -> u32`)**, keeping `EncodeError` focused on
  actual runtime failures (bitrate range, non-finite/out-of-range samples,
  buffer size) while dropping the unreachable `EncodeError::Rate` and
  `EncodeError::Channels` variants from `Encoder::new` / `bitrates` (rejected:
  continuing to take raw `u32` on `Encoder::new` and `Encoder::bitrates`).

### Implementation steps

1. **Typed layouts, ADTS headers, and sample rates (`kodecs-aac/src/config.rs`, `src/lib.rs`)**:
   - Define `SpeakerLayout` covering all numbered decoder configs (`Mono`,
     `Stereo`, `Surround30`, `Surround40`, `Surround50`, `Surround51`,
     `Surround71Front` [config 7], `Surround61` [config 11], `Surround71`
     [config 12]) with `channels(self) -> usize`, plus `Layout::Standard(SpeakerLayout)`
     and `Layout::Program(ProgramLayout)` (carrying `channels(&self) -> &[Channel]`).
   - Replace `Header.channels: u8` with `Header.channel_config: AdtsChannelConfig`
     (`Program` | `Standard(SpeakerLayout)`).
   - Add `AdtsConfig` parsed via `AdtsConfig::parse(first_frame: &[u8]) -> Result<Self, Error>`
     with `config(&self) -> Config`, replacing `Decoder::from_adts`.
   - Add `SampleRate` enum for the 12 ISO standard encoder rates (8, 11.025, 12,
     16, 22.05, 24, 32, 44.1, 48, 64, 88.2, 96 kHz) with `TryFrom<u32>` and
     `hz(self) -> u32`, and use it in `Encoder::new` and `Encoder::bitrates`.

2. **WAVE-ordered output and split `Decoder` / `AdtsDecoder` (`kodecs-aac/src/decoder.rs`, `src/encoder.rs`)**:
   - In `decoder.rs`, reorder channels from MPEG core index to WAVE/FFmpeg
     speaker index when copying `self.pcm` into caller-provided `planes` or
     interleaved `output` for every `Layout::Standard(layout)` (no-op for mono,
     stereo, and PS-expanded mono; zero extra allocations; Rattle core stays
     untouched unless simpler otherwise).
   - Keep `Decoder::new(asc: &[u8])` for raw access units only (dropping
     `from_adts` and `packet_len` from `Decoder`), and expose `AdtsDecoder::new(config: AdtsConfig)`
     with `config()`, `frame_len()`, `packet_len(packet)`, `decode_planar`, and
     `decode_interleaved` over shared internal rendering state.
   - Remove now-impossible `EncodeError::{Rate, Channels}` from `encoder.rs` /
     `src/encode.rt` if appropriate (keep `TryFrom<usize> for ChannelLayout`
     returning a dedicated error or `Option`, and if `.rt` changes, run
     `just rattle-prove`).

3. **Harnesses, examples, docs, and verification**:
   - Update `kodecs-aac-harness/tests/encode.rs` (deleting its 7-row hardcoded
     `LAYOUTS` permutation table so `Encoder -> Decoder` round-trips directly in
     identity channel order!) and `kodecs-aac-harness/src/he.rs` / ISO vector
     checks for the new WAVE output order on numbered configs.
   - Update `kodecs-aac/examples/roundtrip.rs`, `kodecs-aac/fuzz/`,
     `kodecs-aac/README.md`, `kodecs-aac/src/lib.rs`, root `README.md`, and
     `llms.txt`.
   - Land with a `feat(kodecs-aac)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown` with and without `+simd128`,
     `kodecs-aac-harness`, and doctests).

## Hosts

- linux - `just ci`, `kodecs-aac-harness`, and `just rattle-prove` (if `.rt` changes) run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
