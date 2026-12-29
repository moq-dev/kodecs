//! The shell validates every plane before the first update to stream state.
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
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::InvalidChannels => "channel count must be one or two and match the configured stream",
			Self::InvalidFrameLength => "each plane must hold exactly ten milliseconds of samples",
			Self::NonFinite => "input contains NaN or infinity",
			Self::OutOfRange => "input is too large to filter without overflow",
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
		assert!(api::resample(input, output, &mut self.history[..n]));
		Ok(())
	}
}

fn length(frame: &[f32], n: usize) -> Result<(), Error> {
	if frame.len() != n {
		return Err(Error::InvalidFrameLength);
	}
	Ok(())
}

/// Each DC blocker's absolute impulse sum is <2, each analysis row's <4 and
/// the summed synthesis rows' <3*3*4. Leave another bit for rounding.
const FILTER_LIMIT: f32 = f32::MAX / 2048.0;
/// The echo canceller, noise suppression and AGC2 multiply energies. Even 16-bit samples that nobody
/// scaled to one fit, and the square of what 65536 gives a spectrum is far from overflow.
const POWER_LIMIT: f32 = 65536.0;

fn validate(frame: &[f32], n: usize, limit: f32) -> Result<(), Error> {
	length(frame, n)?;
	validate_samples(frame, limit)
}

fn validate_samples(frame: &[f32], limit: f32) -> Result<(), Error> {
	for sample in frame {
		if !sample.is_finite() {
			return Err(Error::NonFinite);
		}
		if sample.abs() > limit {
			return Err(Error::OutOfRange);
		}
	}
	Ok(())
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
pub struct BandsMut<'a>(&'a mut [f32]);

impl BandsMut<'_> {
	/// Inspect the bands, each containing 160 samples.
	pub fn as_slice(&self) -> &[f32] {
		self.0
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
	state: Suppressor,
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
		if !aggressiveness.is_finite() {
			return Err(Error::NonFinite);
		}
		if !(0.0..=1.0).contains(&aggressiveness) {
			return Err(Error::OutOfRange);
		}
		self.aggressiveness = aggressiveness;
		Ok(())
	}

	/// How strongly noise is suppressed, from zero to one.
	pub const fn aggressiveness(&self) -> f32 {
		self.aggressiveness
	}

	/// Suppress noise in ten milliseconds of contiguous 16 kHz bands, as [`BandSplitter`] splits them.
	/// Rejects samples above 65536.
	///
	/// ```compile_fail,E0308
	/// let pcm: &mut [f32] = &mut [0.0; 480];
	/// kodecs_aec::NoiseSuppressor::new().process(pcm).unwrap();
	/// ```
	pub fn process(&mut self, bands: &mut BandsMut<'_>) -> Result<(), Error> {
		validate_samples(bands.0, POWER_LIMIT)?;
		self.apply(bands.0);
		Ok(())
	}

	fn apply(&mut self, bands: &mut [f32]) {
		assert!(self.state.suppress(bands, self.aggressiveness));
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
		if !target_level.is_finite() {
			return Err(Error::NonFinite);
		}
		if !(0.0..=1.0).contains(&target_level) {
			return Err(Error::OutOfRange);
		}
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
		Channels::try_from(planes.len())?;
		let n = planes[0].len();
		if !matches!(n, 160 | 320 | 480) {
			return Err(Error::InvalidFrameLength);
		}
		for plane in planes.iter() {
			validate(plane, n, POWER_LIMIT)?;
		}
		self.apply(planes);
		Ok(())
	}

	fn apply(&mut self, planes: &mut [&mut [f32]]) {
		let (left, rest) = planes.split_first_mut().unwrap();
		let right = rest.first_mut().map_or(&mut [][..], |x| &mut **x);
		assert!(self.state.level(left, right, self.target_level));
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
		assert!(api::analyze(input, storage, &mut self.analysis, false));
		Ok(BandsMut(storage))
	}

	/// Reconstruct one full-rate frame from bands split at this rate.
	pub fn synthesize(&mut self, bands: &BandsMut<'_>, output: &mut [f32]) -> Result<(), Error> {
		let n = self.rate.frame_samples();
		length(output, n)?;
		validate(bands.0, n, FILTER_LIMIT)?;
		assert!(api::synthesize(bands.0, output, &mut self.synthesis));
		Ok(())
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

	fn validate(&self, planes: &[&mut [f32]], limit: f32) -> Result<(), Error> {
		if planes.len() != self.channels.count() {
			return Err(Error::InvalidChannels);
		}
		for plane in planes {
			validate(plane, self.rate.frame_samples(), limit)?;
		}
		Ok(())
	}

	/// Limit one frame in place. Reports whether this input crossed the knee
	/// on either channel, independently of gain recovery from earlier frames.
	pub fn process(&mut self, planes: &mut [&mut [f32]]) -> Result<bool, Error> {
		self.validate(planes, f32::MAX)?;
		Ok(self.apply(planes))
	}

	fn apply(&mut self, planes: &mut [&mut [f32]]) -> bool {
		let (left, rest) = planes.split_first_mut().unwrap();
		let mut silence = [0.0; 480];
		let right = rest.first_mut().map_or(&mut silence[..left.len()], |x| &mut **x);
		let block = self.rate.frame_samples() / 10;
		let mut saturated = false;
		for (l, r) in left.chunks_exact_mut(block).zip(right.chunks_exact_mut(block)) {
			saturated |= api::limit(l, r, &mut self.state);
		}
		saturated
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
	/// `process_render` call to the `process_capture` call.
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
	/// Cancel the echo of render in capture.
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
	render: Stream,
	render_banks: [BandSplitter; 2],
	capture_banks: [BandSplitter; 2],
	renders: Vec<Render>,
	aligner: Box<Aligner>,
	/// One for each capture channel, and for each of those one path from each render channel.
	cancellers: Vec<Canceller>,
	paths: Vec<Path>,
	suppressors: [NoiseSuppressor; 2],
	agc: Agc2,
	limiter: Limiter,
	high_pass_enabled: bool,
	echo_cancellation_enabled: bool,
	noise_suppression_enabled: bool,
	agc_enabled: bool,
	limiter_enabled: bool,
	telemetry: Telemetry,
}

impl AudioProcessor {
	/// Validate both initial levels (finite and in `0..=1`) before allocating
	/// all the storage this processor will need.
	pub fn new(config: Config) -> Result<Self, Error> {
		let render = config.render;
		let capture = config.capture;
		let suppressor = NoiseSuppressor::with_aggressiveness(config.noise_suppression_aggressiveness)?;
		let agc = Agc2::with_target_level(config.agc_target_level)?;
		let mut aligner = bytemuck::zeroed_box::<Aligner>();
		aligner.settle();
		let mut paths = bytemuck::zeroed_vec::<Path>(render.channels.count() * capture.channels.count());
		for path in &mut paths {
			path.init();
		}
		Ok(Self {
			render,
			render_banks: std::array::from_fn(|_| BandSplitter::new(render.rate)),
			capture_banks: std::array::from_fn(|_| BandSplitter::new(capture.rate)),
			renders: bytemuck::zeroed_vec(render.channels.count()),
			aligner,
			cancellers: vec![Canceller::new(); capture.channels.count()],
			paths,
			suppressors: [suppressor.clone(), suppressor],
			agc,
			limiter: Limiter::new(capture.rate, capture.channels),
			high_pass_enabled: config.high_pass,
			echo_cancellation_enabled: config.echo_cancellation,
			noise_suppression_enabled: config.noise_suppression,
			agc_enabled: config.agc,
			limiter_enabled: config.limiter,
			telemetry: Telemetry::default(),
		})
	}

	/// Set how strongly every capture channel suppresses noise, as [`NoiseSuppressor::set_aggressiveness`].
	pub fn set_noise_suppression_aggressiveness(&mut self, aggressiveness: f32) -> Result<(), Error> {
		for suppressor in &mut self.suppressors {
			suppressor.set_aggressiveness(aggressiveness)?;
		}
		Ok(())
	}

	/// Set the speech level of capture to aim for, as [`Agc2::set_target_level`].
	pub fn set_agc_target_level(&mut self, target_level: f32) -> Result<(), Error> {
		self.agc.set_target_level(target_level)
	}

	/// Record ten milliseconds of unfiltered playback as an echo reference.
	/// Call this before the [`Self::process_capture`] that may hear it. A few
	/// calls may come late or in a burst. Play the original input unchanged.
	pub fn process_render(&mut self, input: &[&[f32]]) -> Result<(), Error> {
		if input.len() != self.render.channels.count() {
			return Err(Error::InvalidChannels);
		}
		let n = self.render.rate.frame_samples();
		for plane in input {
			validate(plane, n, POWER_LIMIT)?;
		}
		let mut scratch = [0.0; 480];
		let banks = self.render_banks.iter_mut().zip(&mut self.renders);
		for (plane, (bank, render)) in input.iter().zip(banks) {
			assert!(api::analyze(plane, &mut scratch[..n], &mut bank.analysis, false));
			assert!(render.push(&scratch[..160]));
		}
		Ok(())
	}

	/// Remove DC, echo and noise, level speech, and limit, in place.
	pub fn process_capture(&mut self, planes: &mut [&mut [f32]]) -> Result<Telemetry, Error> {
		self.limiter.validate(planes, POWER_LIMIT)?;
		let n = self.limiter.rate.frame_samples();
		let mut scratch = [0.0; 960];
		let bands = &mut scratch[..n * planes.len()];
		let mut clipped = [false; 2];
		for (i, plane) in planes.iter().enumerate() {
			clipped[i] = api::clips(plane);
			let dest = &mut bands[n * i..][..n];
			assert!(api::analyze(
				plane,
				dest,
				&mut self.capture_banks[i].analysis,
				self.high_pass_enabled,
			));
		}
		let healthy = self.cancellers.iter().any(Canceller::healthy);
		let alignment = self.aligner.align(&self.renders, bands, n, healthy);
		for render in &mut self.renders {
			render.view(alignment.end);
		}
		if alignment.shift != 0 {
			for path in &mut self.paths {
				path.shift(alignment.shift);
			}
		}
		let paths = self.paths.chunks_exact_mut(self.render.channels.count());
		for (i, (canceller, paths)) in self.cancellers.iter_mut().zip(paths).enumerate() {
			if alignment.reset {
				canceller.restart(paths);
			}
			let bands = &mut bands[n * i..][..n];
			if self.echo_cancellation_enabled {
				assert!(canceller.cancel(paths, &self.renders, bands, clipped[i]));
			}
			if self.noise_suppression_enabled {
				self.suppressors[i].apply(bands);
			}
			assert!(api::synthesize(bands, planes[i], &mut self.capture_banks[i].synthesis));
		}
		self.measure();
		if self.agc_enabled {
			self.agc.apply(planes);
		}
		self.telemetry.saturated = if self.limiter_enabled {
			self.limiter.apply(planes)
		} else {
			false
		};
		Ok(self.telemetry)
	}

	fn measure(&mut self) {
		self.telemetry.delay_ms = self.aligner.lag() as f32 / 16.0;
		if !self.echo_cancellation_enabled {
			self.telemetry.erle_db = 0.0;
			self.telemetry.echo_return_loss_db = 0.0;
			self.telemetry.echo_saturated = false;
			return;
		}
		let (mut capture, mut residual, mut echo, mut render) = (0.0, 0.0, 0.0, 0.0);
		self.telemetry.echo_saturated = false;
		for canceller in &self.cancellers {
			let levels = canceller.levels();
			capture += levels.capture;
			residual += levels.residual;
			echo += levels.echo;
			render += levels.render;
			self.telemetry.echo_saturated |= levels.saturated;
		}
		let found = echo > 0.0;
		self.telemetry.erle_db = if found { decibels(capture, residual) } else { 0.0 };
		self.telemetry.echo_return_loss_db = if found { decibels(render, echo) } else { 0.0 };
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
