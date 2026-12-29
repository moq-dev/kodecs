# [S] Make kodecs-aec config immutable, drop render bands scratch, and type channels and subbands

## Goal

Eliminate four misuse classes in `kodecs-aec` before `moq-dev/moq` adopts it:
mid-stream latency corruption from runtime stage-toggle setters, callers
allocating or misusing the throwaway `bands` out-param on
`AudioProcessor::process_render`, invalid `channels: usize` / swapped positional
`(render, capture)` streams, and passing raw time-domain PCM into
`NoiseSuppressor::process` instead of filterbank subbands.

Non-goals: changing the proven Rattle DSP kernels, adding >2-channel support, or
altering AECMOS/quality behavior.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Move all five latency-changing stage toggles (`high_pass`,
  `echo_cancellation`, `noise_suppression`, `agc`, `limiter`) plus explicitly
  named `render: Stream` and `capture: Stream` into a `Config` struct passed to
  `AudioProcessor::new(config)`**, deleting `set_high_pass_enabled`,
  `set_echo_cancellation_enabled`, `set_noise_suppression_enabled`,
  `set_agc_enabled`, and `set_limiter_enabled` (callers wanting a mid-call
  noise-suppression or AGC mute without changing latency or resetting the
  adapted echo filter keep using `set_noise_suppression_aggressiveness(0.0)` and
  `set_agc_target_level(0.0)`, both of which preserve constant latency, and both
  are also configurable in `Config`) (rejected: keeping runtime bypass setters
  with prose warnings not to call them mid-stream).
- ✅ **Remove the caller-supplied `bands: &mut [&mut [f32]]` out-parameter from
  `AudioProcessor::process_render(&mut self, input: &[&[f32]])`**, using a
  stack `[0.0; 480]` scratch buffer internally just as `process_capture` already
  uses `[0.0; 960]` (`dsp.rs:514`), eliminating dummy buffers in every caller and
  preventing callers from accidentally routing subband output to speakers
  (rejected: keeping an unused out-parameter on `process_render`).
- ✅ **Replace `channels: usize` with `Channels::{Mono, Stereo}`** on `Stream`
  and `Limiter::new` (making `Limiter::new` infallible and `AudioProcessor::new`
  fail only if `Config`'s initial aggressiveness/target level is out of range,
  or making `Config` setters validate upfront) (rejected: keeping `usize` with
  runtime `Error::InvalidChannels` on construction).
- ✅ **Wrap split subband buffers in a zero-cost typed wrapper (`Bands` /
  `BandsMut<'a>`) produced by `BandSplitter::split` and consumed by
  `NoiseSuppressor::process` and `BandSplitter::synthesize`**, so feeding raw
  48 kHz time-domain PCM directly to `NoiseSuppressor::process` (or feeding
  subbands to `Limiter`/`Agc2`) is a compile-time error (rejected: keeping raw
  `&mut [f32]` slices on `NoiseSuppressor::process` and `BandSplitter`).

### Implementation steps

1. **Typed `Channels`, `Config`, and `Bands` (`kodecs-aec/src/dsp.rs`, `src/lib.rs`)**:
   - Add `Channels::{Mono, Stereo}` (with `count(self) -> usize` and
     `TryFrom<usize>`) and update `Stream { pub rate: FrameRate, pub channels: Channels }`.
   - Make `Limiter::new(rate: FrameRate, channels: Channels) -> Self` infallible.
   - Add `#[non_exhaustive] pub struct Config` constructed via a two-step named
     entry point `Config::render(stream: Stream).capture(stream: Stream) -> Config`
     (through a tiny `RenderConfig` step, so render and capture can never be
     swapped or omitted while keeping `Config` `#[non_exhaustive]` for future
     fields) with fields `render`, `capture`, `high_pass`, `echo_cancellation`,
     `noise_suppression`, `agc`, `limiter` (all `true` by default), plus
     `noise_suppression_aggressiveness` (`0.75`) and `agc_target_level` (`0.125`).
   - Change `AudioProcessor::new(config: Config) -> Result<Self, Error>` (validating
     initial float parameters before allocating) and delete the five
     `set_*_enabled` methods.
   - Change `AudioProcessor::process_render(&mut self, input: &[&[f32]]) -> Result<(), Error>`
     using an internal stack scratch `[0.0; 480]` per plane (`0..=2` planes).
   - Introduce `Bands` / `BandsMut<'a>` (e.g. `Bands::new(rate: FrameRate)` or
     `BandSplitter::split<'a>(&mut self, input: &[f32], storage: &'a mut [f32]) -> Result<BandsMut<'a>, Error>`,
     taking `&mut BandsMut<'_>` in `NoiseSuppressor::process` and `&BandsMut<'_>` /
     `BandsRef<'_>` in `BandSplitter::synthesize`, with a `as_slice(&self) -> &[f32]`
     inspector for tests/diagnostics).
   - Keep `kodecs-aec`'s `.rt` kernels untouched (no proof churn).

2. **Tests, compile-fail guards, examples, docs, and verification**:
   - Add `compile_fail` doctests proving raw `&mut [f32]` cannot be passed to
     `NoiseSuppressor::process` and `AudioProcessor` has no mid-stream stage
     toggles.
   - Update `kodecs-aec/examples/pipeline.rs`, `kodecs-aec/fuzz/`,
     `kodecs-aec/src/test.rs`, `kodecs-aec/src/dsp/test.rs`,
     `kodecs-aec-harness/` (tests, benches, `wasm_bench.rs`),
     `kodecs-aec/README.md`, and `llms.txt`.
   - Land with a `feat(kodecs-aec)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `wasm32-unknown-unknown`
     with and without `+simd128`, `kodecs-aec-harness/parity.sh`, allocation
     tests, synthetic-RIR tests, and doctests).

## Hosts

- linux - `just ci` and `kodecs-aec-harness/parity.sh` run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
