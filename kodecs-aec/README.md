# kodecs-aec

Acoustic echo cancellation, noise suppression and gain control for ten-millisecond planar
`f32` frames, without allocations after construction.

```rust
use kodecs_aec::{AudioProcessor, Channels, Config, FrameRate, Stream};

let stream = Stream::new(FrameRate::Khz48, Channels::Mono);
let mut processor = AudioProcessor::new(Config::render(stream).capture(stream))?;
let render = [0.0; 480];
let mut capture = [0.0; 480];
processor.process_render(&[&render])?;
let telemetry = processor.process_capture(&mut [&mut capture])?;
assert!(telemetry.delay_ms.is_finite());
# Ok::<(), kodecs_aec::Error>(())
```

Give `AudioProcessor::process_render` what is about to play and
`AudioProcessor::process_capture` what the microphone heard, and capture comes back
without the echo and with less noise, and with speech at an even level. The crate also
supports 16, 32, and 48 kHz planes, one or two channels, DC blocking,
near-perfect two- and three-band splitting and synthesis, 16/32/48 kHz frame
resampling, and a continuous soft-knee limiter with bounded look-ahead. Render and
capture each have their own rate and channel count. Every processing method uses
caller-owned buffers and rejects non-finite input before committing state.

## Echo cancellation

The canceller works on the 0 to 8 kHz band in blocks of 5 ms:

1. **Delay.** A matched filter in the frequency domain finds the echo between 0 and
   500 ms after render, and follows it when it jumps. Render calls may come late or in
   bursts of a few frames, and either stream may pause or lose some.
2. **Linear filters.** For each pair of a render and a capture channel, a partitioned
   filter of 120 ms models the echo path. The main filter is a frequency-domain
   Kalman filter, which slows down by itself under double talk. A faster shadow filter
   relearns when the path changes, and both start over once both add echo.
3. **Residual suppression.** A Wiener gain in each 100 Hz bin takes what the filters
   leave: late reverberation, distortion of the loudspeaker, and an echo path that
   moved. Bands above 8 kHz follow the gain from 4 to 8 kHz. Comfort noise fills in for
   the room's own noise.

There is no resampler for clocks that drift. The filters follow the drift and step by
whole blocks when it adds up. In synthetic rooms, echo stays 30 dB or more down at
100 ppm, and 20 dB or more at 200 ppm.

In rooms that reverberate for much longer than the filters, near-end speech that is
quieter than the echo loses some of its weaker parts. Until the filters find the echo,
or a second or two of render went by without any, as on a headset, everything that may
be echo is suppressed. Near-end speech in that time is ducked while render plays.

`Telemetry` has the linear filter's echo return loss enhancement, the delay, the echo
return loss, and whether the limiter or the microphone saturated.

Choose the stages before constructing the processor. All five are enabled by
default. Set `high_pass`, `echo_cancellation`, `noise_suppression`, `agc`, or
`limiter` to `false` in `Config` to bypass a stage for the entire call. A bypassed stage
adds no delay. Without `echo_cancellation` its state, most of the processor's, isn't
allocated, render is only validated, and `Telemetry::delay_ms` stays zero as nothing
measures it. Without `high_pass`, `echo_cancellation` and `noise_suppression` capture
skips the filter bank too, and with all five off it passes through bit for bit.

`AudioProcessor::reset` starts over for another call without allocating, and keeps the
formats, the stages and both levels. The standalone processors have a `reset` too.

To keep the delay and the adapted echo filter during a call, use
`set_noise_suppression_aggressiveness(0.0)` to keep the noise or
`set_agc_target_level(0.0)` to let gain return to unity. Both levels accept
finite values from zero through one, including their initial values in `Config`.

The algorithms come from the literature, and no code from another canceller:
Enzner and Vary, "Frequency-domain adaptive Kalman filter for acoustic echo control in
hands-free telephones" (2006), Valin, "On adjusting the learning rate in frequency
domain echo cancellation with double-talk" (2007), Ephraim and Malah, "Speech
enhancement using a minimum mean-square error short-time spectral amplitude estimator"
(1984) for the decision-directed gain, and Martin, "Noise power spectral density
estimation based on optimal smoothing and minimum statistics" (2001).

## Noise suppression

For standalone suppression, split each frame into 16 kHz bands. Keep the same
splitter and suppressor for successive frames of one channel. The returned
`BandsMut` borrows the supplied storage until synthesis finishes. A suppressor starts
over when the rate of the bands changes.

```rust
use kodecs_aec::{BandSplitter, FrameRate, NoiseSuppressor};

let mut bank = BandSplitter::new(FrameRate::Khz48);
let mut suppressor = NoiseSuppressor::new();
let mut storage = [0.0; 480];
let mut mic = [0.0; 480];
let mut bands = bank.split(&mic, &mut storage)?;
suppressor.process(&mut bands)?;
bank.synthesize(&bands, &mut mic)?;
# Ok::<(), kodecs_aec::Error>(())
```

Each 16 kHz band goes through half-overlapping windows of 10 ms, and each 100 Hz bin gets
its own gain, down to -18 dB by default and -24 dB at most. A steady noise is learned in
two to three seconds, during speech too, and followed when it gets louder. So a held note
fades after about a second, and music needs an aggressiveness of zero, which keeps the
noise, and the delay. The estimator is that of Gerkmann and
Hendriks, "Unbiased MMSE-based noise power estimation with low complexity and low tracking
delay" (2012).

## Gain control

AGC2 brings speech to an RMS of 0.125 with one gain for all channels, from -12 to 12 dB.
The gain rises by up to 6 dB a second, holds within 1 dB through silence, and ignores
clicks. It never raises steady background noise beyond -50 dBFS, nor takes anything
quieter than that for speech, such as what is left of an echo. A sound that hardly changes
for a second and a half counts as background, even a held vowel. Until a new sound dips as
speech does, it can lower the gain but not raise it. A target of zero turns it off.

## Latency and response

With all stages enabled, `AudioProcessor::process_capture` delays its input by the filter bank, the overlapping
windows of the canceller and of noise suppression, and the limiter's one-millisecond
look-ahead:

| Capture rate | Filter bank | Canceller | Noise suppression | Limiter | Total |
| --- | --- | --- | --- | --- | --- |
| 16 kHz | none | 5 ms | 5 ms | 1 ms | 11 ms |
| 32 kHz | 3.94 ms (126 samples) | 5 ms | 5 ms | 1 ms | 14.94 ms |
| 48 kHz | 3.94 ms (189 samples) | 5 ms | 5 ms | 1 ms | 14.94 ms |

Splitting then synthesizing reproduces a full-scale signal, delayed, to within one
16-bit PCM step rather than exactly. The DC blocker is two 60 Hz one-pole high-pass
filters and applies only to capture.

`Resampler` reuses the bank's low band, so downsampling then upsampling also takes
3.94 ms. Its response is flat up to 7 kHz, is 3 dB down at 8 kHz in each direction,
and rolls off until about 9 kHz. What a downsampler passes between 8 and 9 kHz folds
into 7 to 8 kHz. The bank cancels that alias when it synthesizes all bands, but a
resampler alone can't, so it is not transparent in the top 1 kHz of a 16 kHz stream.

`AudioProcessor`, `NoiseSuppressor` and `Agc2` reject samples above 65536 with
`Error::OutOfRange`, as they multiply energies. `BandSplitter` and `Resampler` reject samples above
`f32::MAX / 2048`, which leaves their filters room to sum without overflow.

## Verification

The numerical kernels in `src/*.rt`, the echo canceller among them, are translated by
`snek`. Rattle proves that they never panic, so that every index and integer operation
is in range, and that they terminate. It proves nothing about how well they cancel, nor
that a float is finite. The native pipeline checks the shape and values of every
plane before changing stream state. The safe Rust adapter owns the storage and
reports `Error::OutOfMemory` if echo cancellation setup fails.

What the canceller achieves is tested instead, in synthetic rooms: convergence, double
talk, stereo, distortion and clipping, delays that jump, and clocks that drift. Noise
suppression and AGC2 run over 10 to 30 seconds of fan, pink noise, babble, speech in each of
them, and knocks. Fuzzing
looks for calls that make the output or the telemetry not finite. A test counts
allocations.

This crate is BSD-3-Clause licensed. See `LICENSE`.

The native-Rattle processing modules are certified with `specs/Allows.antt` as `no_more` paths. Their MIR permits no heap allocation or system call. The thin Rust adapters remain covered by the crate tests.
