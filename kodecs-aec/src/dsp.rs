//! Adapters for the caller's planes and the storage the pipeline borrows.
#![forbid(unsafe_code)]

use crate::api::{self, Aligner, Canceller, Controller, Path, Render, Suppressor};

#[cfg(test)]
mod test;

/// Invalid frames leave all planes and stream state untouched.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
	/// The channel count must be one or two and match the configured stream.
	InvalidChannels,
	/// Each plane must contain exactly ten milliseconds of samples at its rate.
	InvalidFrameLength,
	/// Input contained NaN or infinity.
	NonFinite,
	/// A finite input would leave insufficient numerical headroom for filtering.
	OutOfRange,
	/// The processor could not reserve its echo cancellation state.
	OutOfMemory,
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::InvalidChannels => "channel count must be one or two and match the configured stream",
			Self::InvalidFrameLength => "each plane must hold exactly ten milliseconds of samples",
			Self::NonFinite => "input contains NaN or infinity",
			Self::OutOfRange => "input is too large to filter without overflow",
			Self::OutOfMemory => "could not allocate echo cancellation state",
		})
	}
}

impl std::error::Error for Error {}

/// Sample rate of one direction of an audio stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameRate {
	/// 16 kHz.
	Khz16,
	/// 32 kHz.
	Khz32,
	/// 48 kHz.
	Khz48,
}

impl FrameRate {
	/// Number of samples per plane per ten milliseconds.
	pub const fn frame_samples(self) -> usize {
		match self {
			Self::Khz16 => 160,
			Self::Khz32 => 320,
			Self::Khz48 => 480,
		}
	}

	/// Delay in full-rate samples of one analysis and synthesis pair.
	pub const fn bank_delay(self) -> usize {
		match self {
			Self::Khz16 => 0,
			Self::Khz32 => 126,
			Self::Khz48 => 189,
		}
	}
}

/// Resample one stream between 16 kHz and a higher rate, retaining FIR history.
#[derive(Clone)]
pub struct Resampler {
	input: FrameRate,
	output: FrameRate,
	history: [f32; 193],
}

impl Resampler {
	/// Downsample a channel at this rate to 16 kHz.
	pub const fn downsample(from: FrameRate) -> Self {
		Self {
			input: from,
			output: FrameRate::Khz16,
			history: [0.0; 193],
		}
	}

	/// Upsample a 16 kHz channel to this rate.
	pub const fn upsample(to: FrameRate) -> Self {
		Self {
			input: FrameRate::Khz16,
			output: to,
			history: [0.0; 193],
		}
	}

	/// Convert one ten-millisecond plane. At 16 kHz this is an identity operation.
	pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), Error> {
		validate(input, self.input.frame_samples(), FILTER_LIMIT)?;
		length(output, self.output.frame_samples())?;
		let n = if self.output == FrameRate::Khz16 { 193 } else { 189 };
		kernel(api::resample(input, output, &mut self.history[..n]))
	}

	/// Start over with silent history.
	pub fn reset(&mut self) {
		*self = Self {
			input: self.input,
			output: self.output,
			history: [0.0; 193],
		};
	}
}

fn length(frame: &[f32], n: usize) -> Result<(), Error> {
	if frame.len() != n {
		return Err(Error::InvalidFrameLength);
	}
	Ok(())
}

/// Every kernel checks the lengths of its slices before it changes anything, and reports only that.
fn kernel(fits: bool) -> Result<(), Error> {
	if fits { Ok(()) } else { Err(Error::InvalidFrameLength) }
}

/// Each DC blocker's absolute impulse sum is <2, each analysis row's <4 and
/// the summed synthesis rows' <3*3*4. Leave another bit for rounding.
const FILTER_LIMIT: f32 = f32::MAX / 2048.0;
/// The echo canceller, noise suppression and AGC2 multiply energies. Even 16-bit samples that nobody
/// scaled to one fit, and the square of what 65536 gives a spectrum is far from overflow.
const POWER_LIMIT: f32 = 65536.0;

fn invalid(error: api::Invalid) -> Error {
	match error {
		api::Invalid::Channels => Error::InvalidChannels,
		api::Invalid::Length => Error::InvalidFrameLength,
		api::Invalid::NonFinite => Error::NonFinite,
		api::Invalid::OutOfRange => Error::OutOfRange,
	}
}

fn validate(frame: &[f32], n: usize, limit: f32) -> Result<(), Error> {
	api::validate(frame, n, limit).map_err(invalid)
}

// Preserve the count even when a missing plane is represented by an empty slice.
fn pair<'a>(planes: &'a mut [&mut [f32]]) -> (&'a mut [f32], &'a mut [f32]) {
	match planes {
		[left, right, ..] => (left, right),
		[left] => (left, &mut []),
		[] => (&mut [], &mut []),
	}
}

/// One or two planar audio channels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Channels {
	/// One channel.
	Mono,
	/// Two channels.
	Stereo,
}

impl Channels {
	/// Number of planes per frame.
	pub const fn count(self) -> usize {
		match self {
			Self::Mono => 1,
			Self::Stereo => 2,
		}
	}
}

impl TryFrom<usize> for Channels {
	type Error = Error;

	fn try_from(value: usize) -> Result<Self, Self::Error> {
		match value {
			1 => Ok(Self::Mono),
			2 => Ok(Self::Stereo),
			_ => Err(Error::InvalidChannels),
		}
	}
}

/// Ten milliseconds of contiguous 16 kHz subbands, low first.
/// Only [`BandSplitter::split`] produces this view into caller-owned storage.
#[derive(Debug)]
pub struct BandsMut<'a> {
	rate: FrameRate,
	samples: &'a mut [f32],
}

impl BandsMut<'_> {
	/// Inspect the bands, each containing 160 samples.
	pub fn as_slice(&self) -> &[f32] {
		self.samples
	}
}

/// Streaming filter bank for one channel. Keep a separate instance for each
/// direction and channel. Bands are contiguous, 160 samples each, low first.
#[derive(Clone)]
pub struct BandSplitter {
	rate: FrameRate,
	analysis: [f32; 193],
	synthesis: [f32; 189],
}

/// Suppresses steady noise in the bands of one channel. Keep one instance for each channel.
///
/// The noise estimate of each 100 Hz bin adapts all the time, also during speech, and takes two to three
/// seconds to learn a new noise. The output is always [`NoiseSuppressor::DELAY`] samples of a band late.
#[derive(Clone)]
pub struct NoiseSuppressor {
	aggressiveness: f32,
	/// The rate of the bands that the state is of, once there were any.
	rate: Option<FrameRate>,
	state: Suppressor,
}

fn level(value: f32) -> Result<(), Error> {
	if !value.is_finite() {
		return Err(Error::NonFinite);
	}
	if !(0.0..=1.0).contains(&value) {
		return Err(Error::OutOfRange);
	}
	Ok(())
}

impl Default for NoiseSuppressor {
	fn default() -> Self {
		Self::new()
	}
}

impl NoiseSuppressor {
	/// Delay in samples of a 16 kHz band, which is five milliseconds.
	pub const DELAY: usize = 80;

	/// Start with silence and an aggressiveness of 0.75.
	pub fn new() -> Self {
		Self {
			aggressiveness: 0.75,
			rate: None,
			state: Suppressor::new(),
		}
	}

	/// Start with silence and this aggressiveness, from zero to one.
	pub fn with_aggressiveness(aggressiveness: f32) -> Result<Self, Error> {
		let mut result = Self::new();
		result.set_aggressiveness(aggressiveness)?;
		Ok(result)
	}

	/// Suppress noise by up to 24 dB times this, from zero to one. Zero keeps the noise, and the delay.
	pub fn set_aggressiveness(&mut self, aggressiveness: f32) -> Result<(), Error> {
		level(aggressiveness)?;
		self.aggressiveness = aggressiveness;
		Ok(())
	}

	/// How strongly noise is suppressed, from zero to one.
	pub const fn aggressiveness(&self) -> f32 {
		self.aggressiveness
	}

	/// Suppress noise in ten milliseconds of contiguous 16 kHz bands, as [`BandSplitter`] splits them.
	/// Rejects samples above 65536. Bands split at another rate than the last are another stream, for which
	/// it starts over as [`Self::reset`] does.
	///
	/// ```compile_fail,E0308
	/// let pcm: &mut [f32] = &mut [0.0; 480];
	/// kodecs_aec::NoiseSuppressor::new().process(pcm).unwrap();
	/// ```
	pub fn process(&mut self, bands: &mut BandsMut<'_>) -> Result<(), Error> {
		validate(bands.samples, bands.samples.len(), POWER_LIMIT)?;
		self.apply(bands.rate, bands.samples)
	}

	/// Forget the noise and the delayed samples, and keep the aggressiveness.
	pub fn reset(&mut self) {
		self.rate = None;
		self.state = Suppressor::new();
	}

	fn apply(&mut self, rate: FrameRate, bands: &mut [f32]) -> Result<(), Error> {
		if self.rate.is_some_and(|last| last != rate) {
			self.reset();
		}
		self.rate = Some(rate);
		kernel(self.state.suppress(bands, self.aggressiveness))
	}
}

/// Levels speech to a target RMS by one slow gain, from -12 to 12 dB, for all channels.
///
/// It never amplifies steady background noise beyond -50 dBFS, holds its gain through silence, and ignores
/// clicks and knocks. Loud peaks need a [`Limiter`] after it.
#[derive(Clone)]
pub struct Agc2 {
	target_level: f32,
	state: Controller,
}

impl Default for Agc2 {
	fn default() -> Self {
		Self::new()
	}
}

impl Agc2 {
	/// Start with a gain of one and a target of 0.125, which is -18 dBFS.
	pub fn new() -> Self {
		Self {
			target_level: 0.125,
			state: Controller::new(),
		}
	}

	/// Start with a gain of one and this target, from zero to one.
	pub fn with_target_level(target_level: f32) -> Result<Self, Error> {
		let mut result = Self::new();
		result.set_target_level(target_level)?;
		Ok(result)
	}

	/// Set the RMS of speech to aim for, up to one. Zero lets the gain return to one and stay there.
	pub fn set_target_level(&mut self, target_level: f32) -> Result<(), Error> {
		level(target_level)?;
		self.target_level = target_level;
		Ok(())
	}

	/// The RMS of speech to aim for.
	pub const fn target_level(&self) -> f32 {
		self.target_level
	}

	/// Level ten milliseconds of one or two channels in place. The louder one counts. Rejects samples
	/// above 65536.
	pub fn process(&mut self, planes: &mut [&mut [f32]]) -> Result<(), Error> {
		let channels = planes.len();
		let (left, right) = pair(planes);
		api::planes(
			api::Layout {
				samples: left.len(),
				channels,
			},
			channels,
			left,
			right,
			POWER_LIMIT,
		)
		.map_err(invalid)?;
		kernel(self.state.level(left, right, self.target_level))
	}

	/// Return to a gain of one, and forget the levels of speech and noise. Keep the target.
	pub fn reset(&mut self) {
		self.state = Controller::new();
	}
}

impl BandSplitter {
	/// Start with silent history.
	pub const fn new(rate: FrameRate) -> Self {
		Self {
			rate,
			analysis: [0.0; 193],
			synthesis: [0.0; 189],
		}
	}

	/// Analyze a full-rate frame into all bands.
	pub fn split<'a>(&mut self, input: &[f32], storage: &'a mut [f32]) -> Result<BandsMut<'a>, Error> {
		let n = self.rate.frame_samples();
		length(storage, n)?;
		validate(input, n, FILTER_LIMIT)?;
		self.analyze(input, storage, false)?;
		Ok(BandsMut {
			rate: self.rate,
			samples: storage,
		})
	}

	/// Reconstruct one full-rate frame from bands split at this rate.
	pub fn synthesize(&mut self, bands: &BandsMut<'_>, output: &mut [f32]) -> Result<(), Error> {
		let n = self.rate.frame_samples();
		length(output, n)?;
		validate(bands.samples, n, FILTER_LIMIT)?;
		self.combine(bands.samples, output)
	}

	/// Start over with silent history.
	pub fn reset(&mut self) {
		*self = Self::new(self.rate);
	}

	fn analyze(&mut self, input: &[f32], bands: &mut [f32], high_pass: bool) -> Result<(), Error> {
		kernel(api::analyze(input, bands, &mut self.analysis, high_pass))
	}

	fn combine(&mut self, bands: &[f32], output: &mut [f32]) -> Result<(), Error> {
		kernel(api::synthesize(bands, output, &mut self.synthesis))
	}
}

/// Linked mono/stereo soft-knee limiter. Every plane is delayed by one
/// millisecond. Feed a silent frame to drain the final samples.
#[derive(Clone)]
pub struct Limiter {
	rate: FrameRate,
	channels: Channels,
	state: [f32; 98],
}

impl Limiter {
	/// Start with silence and unity gain.
	pub fn new(rate: FrameRate, channels: Channels) -> Self {
		let mut state = [0.0; 98];
		state[96..].fill(1.0);
		Self { rate, channels, state }
	}

	/// Limit one frame in place. Reports whether this input crossed the knee
	/// on either channel, independently of gain recovery from earlier frames.
	pub fn process(&mut self, planes: &mut [&mut [f32]]) -> Result<bool, Error> {
		let count = planes.len();
		let (left, right) = pair(planes);
		api::planes(
			Stream::new(self.rate, self.channels).into(),
			count,
			left,
			right,
			f32::MAX,
		)
		.map_err(invalid)?;
		api::limit_frame(left, right, &mut self.state).map_err(invalid)
	}

	/// Start over with silence and unity gain.
	pub fn reset(&mut self) {
		*self = Self::new(self.rate, self.channels);
	}
}

/// Live capture measurements. Echo metrics are zero until an echo is found and once it is
/// lost, and hold their last value while render is silent or the microphone is muted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Telemetry {
	/// Echo return loss enhancement in decibels, of the linear filter alone.
	/// Residual suppression doesn't count, so that muting everything can't look good.
	pub erle_db: f32,
	/// Estimated render-to-capture delay in milliseconds, counted from the
	/// `process_render` call to the `process_capture` call. Zero without
	/// [`Config::echo_cancellation`], which is what estimates it.
	pub delay_ms: f32,
	/// Echo return loss in decibels, from render to its echo in capture.
	pub echo_return_loss_db: f32,
	/// Either channel crossed the limiter knee in the last capture frame.
	pub saturated: bool,
	/// Capture clipped within the last 100 ms while render was playing, so its
	/// echo is distorted and is suppressed harder.
	pub echo_saturated: bool,
}

/// Format of one direction of an [`AudioProcessor`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Stream {
	/// Sample rate of every plane.
	pub rate: FrameRate,
	/// Number of planes, one or two.
	pub channels: Channels,
}

impl Stream {
	/// Describe one direction.
	pub const fn new(rate: FrameRate, channels: Channels) -> Self {
		Self { rate, channels }
	}
}

impl From<Stream> for api::Layout {
	fn from(stream: Stream) -> Self {
		Self {
			samples: stream.rate.frame_samples(),
			channels: stream.channels.count(),
		}
	}
}

/// Select the stages once per call to keep the capture latency fixed.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Config {
	/// Format of the playback reference.
	pub render: Stream,
	/// Format of the microphone input and processed output.
	pub capture: Stream,
	/// Block DC and low-frequency rumble in capture.
	pub high_pass: bool,
	/// Cancel the echo of render in capture, and measure it for [`Telemetry`].
	/// Without it, render is only validated.
	pub echo_cancellation: bool,
	/// Suppress stationary noise.
	pub noise_suppression: bool,
	/// Level speech with AGC2.
	pub agc: bool,
	/// Limit peaks with one millisecond of lookahead.
	pub limiter: bool,
	/// Initial noise suppression strength from zero to one, default 0.75.
	pub noise_suppression_aggressiveness: f32,
	/// Initial speech RMS target from zero to one, default 0.125.
	pub agc_target_level: f32,
}

/// Playback format awaiting the microphone format.
#[derive(Clone, Copy, Debug)]
pub struct RenderConfig(Stream);

impl Config {
	/// Start with the format of the audio about to play.
	pub const fn render(stream: Stream) -> RenderConfig {
		RenderConfig(stream)
	}
}

impl RenderConfig {
	/// Finish with the microphone format. All stages default to enabled.
	pub const fn capture(self, stream: Stream) -> Config {
		Config {
			render: self.0,
			capture: stream,
			high_pass: true,
			echo_cancellation: true,
			noise_suppression: true,
			agc: true,
			limiter: true,
			noise_suppression_aggressiveness: 0.75,
			agc_target_level: 0.125,
		}
	}
}

/// Cancels the echo of render in capture, for caller-owned planar audio.
/// Each direction can have its own rate and channel layout.
/// Choose stages in [`Config`] before starting the call.
///
/// ```compile_fail,E0599
/// fn change_latency(processor: &mut kodecs_aec::AudioProcessor) {
///     processor.set_noise_suppression_enabled(false);
/// }
/// ```
#[derive(Clone)]
pub struct AudioProcessor {
	render: api::Layout,
	stages: api::Stages,
	capture_banks: [api::Bank; 2],
	echo: EchoStage,
	suppressors: [Suppressor; 2],
	controller: Controller,
	limiter: Limiter,
	telemetry: Telemetry,
}

/// The empty slices disable echo without allocating any state.
#[derive(Clone, Default)]
struct EchoStage {
	/// One for each render channel.
	banks: Vec<api::Bank>,
	renders: Vec<Render>,
	aligners: Vec<Aligner>,
	/// One for each capture channel, and for each of those one path from each render channel.
	cancellers: Vec<Canceller>,
	paths: Vec<Path>,
}

impl EchoStage {
	fn new(render: Stream, capture: Channels) -> Result<Self, Error> {
		let (renders, captures) = (render.channels.count(), capture.count());
		// Large enough that none of it may pass through the stack.
		let mut banks = Vec::new();
		banks.try_reserve_exact(renders).map_err(|_| Error::OutOfMemory)?;
		banks.resize(renders, SILENT);
		let mut stage = Self {
			banks,
			renders: bytemuck::try_zeroed_vec(renders).map_err(|_| Error::OutOfMemory)?,
			aligners: bytemuck::try_zeroed_vec(1).map_err(|_| Error::OutOfMemory)?,
			cancellers: bytemuck::try_zeroed_vec(captures).map_err(|_| Error::OutOfMemory)?,
			paths: bytemuck::try_zeroed_vec(renders * captures).map_err(|_| Error::OutOfMemory)?,
		};
		stage.init();
		Ok(stage)
	}

	/// Initialize the cancellers and complete the zeroed aligner and paths.
	fn init(&mut self) {
		self.aligners.iter_mut().for_each(Aligner::settle);
		self.cancellers.iter_mut().for_each(Canceller::init);
		self.paths.iter_mut().for_each(Path::init);
	}

	fn reset(&mut self) {
		self.banks.fill(SILENT);
		bytemuck::fill_zeroes(&mut self.renders);
		bytemuck::fill_zeroes(&mut self.aligners);
		bytemuck::fill_zeroes(&mut self.paths);
		self.init();
	}
}

const SILENT: api::Bank = api::Bank {
	analysis: [0.0; 193],
	synthesis: [0.0; 189],
};

impl AudioProcessor {
	/// Validate both initial levels (finite and in `0..=1`) before allocating
	/// all the storage this processor will need.
	pub fn new(config: Config) -> Result<Self, Error> {
		level(config.noise_suppression_aggressiveness)?;
		level(config.agc_target_level)?;
		let capture = config.capture;
		Ok(Self {
			render: config.render.into(),
			stages: api::Stages {
				layout: capture.into(),
				high_pass: config.high_pass,
				noise: config.noise_suppression,
				strength: config.noise_suppression_aggressiveness,
				agc: config.agc,
				target: config.agc_target_level,
				limiter: config.limiter,
			},
			capture_banks: [SILENT; 2],
			echo: if config.echo_cancellation {
				EchoStage::new(config.render, capture.channels)?
			} else {
				EchoStage::default()
			},
			suppressors: [Suppressor::new(); 2],
			controller: Controller::new(),
			limiter: Limiter::new(capture.rate, capture.channels),
			telemetry: Telemetry::default(),
		})
	}

	/// Start over for another call, as a new processor would but without allocating. Keep the formats, the
	/// stages, and both levels as last set.
	pub fn reset(&mut self) {
		self.capture_banks.fill(SILENT);
		self.echo.reset();
		self.suppressors.fill(Suppressor::new());
		self.controller = Controller::new();
		self.limiter.reset();
		self.telemetry = Telemetry::default();
	}

	/// Set how strongly every capture channel suppresses noise, as [`NoiseSuppressor::set_aggressiveness`].
	pub fn set_noise_suppression_aggressiveness(&mut self, aggressiveness: f32) -> Result<(), Error> {
		level(aggressiveness)?;
		self.stages.strength = aggressiveness;
		Ok(())
	}

	/// Set the speech level of capture to aim for, as [`Agc2::set_target_level`].
	pub fn set_agc_target_level(&mut self, target_level: f32) -> Result<(), Error> {
		level(target_level)?;
		self.stages.target = target_level;
		Ok(())
	}

	/// Record ten milliseconds of unfiltered playback as an echo reference.
	/// Call this before the [`Self::process_capture`] that may hear it. A few
	/// calls may come late or in a burst. Play the original input unchanged.
	pub fn process_render(&mut self, input: &[&[f32]]) -> Result<(), Error> {
		api::process_render(
			self.render,
			input.len(),
			input.first().copied().unwrap_or_default(),
			input.get(1).copied().unwrap_or_default(),
			&mut self.echo.banks,
			&mut self.echo.renders,
		)
		.map_err(invalid)
	}

	/// Remove DC, echo and noise, level speech, and limit, in place.
	pub fn process_capture(&mut self, planes: &mut [&mut [f32]]) -> Result<Telemetry, Error> {
		let count = planes.len();
		let (left, right) = pair(planes);
		let m = api::process_capture(
			self.stages,
			count,
			left,
			right,
			&mut self.capture_banks,
			&mut self.echo.renders,
			&mut self.echo.aligners,
			&mut self.echo.cancellers,
			&mut self.echo.paths,
			&mut self.suppressors,
			&mut self.controller,
			&mut self.limiter.state,
		)
		.map_err(invalid)?;
		self.telemetry = Telemetry {
			delay_ms: m.lag as f32 / 16.0,
			echo_saturated: m.echo_saturated,
			saturated: m.saturated,
			erle_db: if m.echo > 0.0 {
				decibels(m.capture, m.residual)
			} else {
				0.0
			},
			echo_return_loss_db: if m.echo > 0.0 { decibels(m.render, m.echo) } else { 0.0 },
		};
		Ok(self.telemetry)
	}

	/// Last successful capture measurements.
	pub const fn telemetry(&self) -> Telemetry {
		self.telemetry
	}
}

/// The ratio of two energies. The floor keeps it finite.
fn decibels(above: f32, below: f32) -> f32 {
	10.0 * ((above + 1e-20) / (below + 1e-20)).log10()
}
