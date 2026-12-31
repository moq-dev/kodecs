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
	/// Rejects samples above 65536. Bands split at another rate than the last are another stream, for which
	/// it starts over as [`Self::reset`] does.
	///
	/// ```compile_fail,E0308
	/// let pcm: &mut [f32] = &mut [0.0; 480];
	/// kodecs_aec::NoiseSuppressor::new().process(pcm).unwrap();
	/// ```
	pub fn process(&mut self, bands: &mut BandsMut<'_>) -> Result<(), Error> {
		validate_samples(bands.samples, POWER_LIMIT)?;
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
		self.apply(planes)
	}

	/// Return to a gain of one, and forget the levels of speech and noise. Keep the target.
	pub fn reset(&mut self) {
		self.state = Controller::new();
	}

	fn apply(&mut self, planes: &mut [&mut [f32]]) -> Result<(), Error> {
		let (left, rest) = planes.split_first_mut().ok_or(Error::InvalidChannels)?;
		let right = rest.first_mut().map_or(&mut [][..], |x| &mut **x);
		kernel(self.state.level(left, right, self.target_level))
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
		self.apply(planes)
	}

	/// Start over with silence and unity gain.
	pub fn reset(&mut self) {
		*self = Self::new(self.rate, self.channels);
	}

	fn apply(&mut self, planes: &mut [&mut [f32]]) -> Result<bool, Error> {
		let (left, rest) = planes.split_first_mut().ok_or(Error::InvalidChannels)?;
		let mut silence = [0.0; 480];
		let right = rest.first_mut().map_or(&mut silence[..left.len()], |x| &mut **x);
		let block = self.rate.frame_samples() / 10;
		let mut saturated = false;
		for (l, r) in left.chunks_exact_mut(block).zip(right.chunks_exact_mut(block)) {
			saturated |= api::limit(l, r, &mut self.state);
		}
		Ok(saturated)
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
	render: Stream,
	capture_banks: [BandSplitter; 2],
	/// None when bypassed, as its state is most of the processor's.
	echo: Option<EchoStage>,
	suppressors: [NoiseSuppressor; 2],
	agc: Agc2,
	limiter: Limiter,
	high_pass_enabled: bool,
	noise_suppression_enabled: bool,
	agc_enabled: bool,
	limiter_enabled: bool,
	telemetry: Telemetry,
}

/// What it takes to cancel echo, and to find its delay.
#[derive(Clone)]
struct EchoStage {
	/// One for each render channel.
	banks: Vec<BandSplitter>,
	renders: Vec<Render>,
	aligner: Box<Aligner>,
	/// One for each capture channel, and for each of those one path from each render channel.
	cancellers: Vec<Canceller>,
	paths: Vec<Path>,
}

impl EchoStage {
	fn new(render: Stream, capture: Channels) -> Self {
		let (renders, captures) = (render.channels.count(), capture.count());
		// Large enough that none of it may pass through the stack.
		let mut stage = Self {
			banks: vec![BandSplitter::new(render.rate); renders],
			renders: bytemuck::zeroed_vec(renders),
			aligner: bytemuck::zeroed_box(),
			cancellers: bytemuck::zeroed_vec(captures),
			paths: bytemuck::zeroed_vec(renders * captures),
		};
		stage.init();
		stage
	}

	/// Set what isn't zero at the start.
	fn init(&mut self) {
		self.aligner.settle();
		self.cancellers.iter_mut().for_each(Canceller::init);
		self.paths.iter_mut().for_each(Path::init);
	}

	fn reset(&mut self) {
		self.banks.iter_mut().for_each(BandSplitter::reset);
		bytemuck::fill_zeroes(&mut self.renders);
		bytemuck::write_zeroes(&mut *self.aligner);
		bytemuck::fill_zeroes(&mut self.cancellers);
		bytemuck::fill_zeroes(&mut self.paths);
		self.init();
	}

	/// Record one valid frame of render.
	fn hear(&mut self, input: &[&[f32]]) -> Result<(), Error> {
		let mut scratch = [0.0; 480];
		for (plane, (bank, render)) in input.iter().zip(self.banks.iter_mut().zip(&mut self.renders)) {
			let bands = &mut scratch[..plane.len()];
			bank.analyze(plane, bands, false)?;
			kernel(render.push(&bands[..160]))?;
		}
		Ok(())
	}

	/// Cancel one frame in place, whose channels have `n` samples each in contiguous bands.
	fn cancel(&mut self, bands: &mut [f32], n: usize, clipped: [bool; 2]) -> Result<(), Error> {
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
		let paths = self.paths.chunks_exact_mut(self.renders.len());
		let channels = bands.chunks_exact_mut(n).zip(clipped);
		for ((canceller, paths), (bands, clipped)) in self.cancellers.iter_mut().zip(paths).zip(channels) {
			if alignment.reset {
				canceller.restart(paths);
			}
			kernel(canceller.cancel(paths, &self.renders, bands, clipped))?;
		}
		Ok(())
	}

	/// Everything but whether the limiter saturated.
	fn measure(&self) -> Telemetry {
		let mut telemetry = Telemetry {
			delay_ms: self.aligner.lag() as f32 / 16.0,
			..Telemetry::default()
		};
		let (mut capture, mut residual, mut echo, mut render) = (0.0, 0.0, 0.0, 0.0);
		for canceller in &self.cancellers {
			let levels = canceller.levels();
			capture += levels.capture;
			residual += levels.residual;
			echo += levels.echo;
			render += levels.render;
			telemetry.echo_saturated |= levels.saturated;
		}
		if echo > 0.0 {
			telemetry.erle_db = decibels(capture, residual);
			telemetry.echo_return_loss_db = decibels(render, echo);
		}
		telemetry
	}
}

impl AudioProcessor {
	/// Validate both initial levels (finite and in `0..=1`) before allocating
	/// all the storage this processor will need.
	pub fn new(config: Config) -> Result<Self, Error> {
		let render = config.render;
		let capture = config.capture;
		let suppressor = NoiseSuppressor::with_aggressiveness(config.noise_suppression_aggressiveness)?;
		let agc = Agc2::with_target_level(config.agc_target_level)?;
		Ok(Self {
			render,
			capture_banks: std::array::from_fn(|_| BandSplitter::new(capture.rate)),
			echo: config
				.echo_cancellation
				.then(|| EchoStage::new(render, capture.channels)),
			suppressors: [suppressor.clone(), suppressor],
			agc,
			limiter: Limiter::new(capture.rate, capture.channels),
			high_pass_enabled: config.high_pass,
			noise_suppression_enabled: config.noise_suppression,
			agc_enabled: config.agc,
			limiter_enabled: config.limiter,
			telemetry: Telemetry::default(),
		})
	}

	/// Start over for another call, as a new processor would but without allocating. Keep the formats, the
	/// stages, and both levels as last set.
	pub fn reset(&mut self) {
		self.capture_banks.iter_mut().for_each(BandSplitter::reset);
		if let Some(echo) = &mut self.echo {
			echo.reset();
		}
		self.suppressors.iter_mut().for_each(NoiseSuppressor::reset);
		self.agc.reset();
		self.limiter.reset();
		self.telemetry = Telemetry::default();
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
		for plane in input {
			validate(plane, self.render.rate.frame_samples(), POWER_LIMIT)?;
		}
		self.echo.as_mut().map_or(Ok(()), |echo| echo.hear(input))
	}

	/// Remove DC, echo and noise, level speech, and limit, in place.
	pub fn process_capture(&mut self, planes: &mut [&mut [f32]]) -> Result<Telemetry, Error> {
		self.limiter.validate(planes, POWER_LIMIT)?;
		// The filter bank has a delay and a ripple of its own, so only split for a stage that needs bands.
		if self.high_pass_enabled || self.echo.is_some() || self.noise_suppression_enabled {
			self.filter(planes)?;
		}
		let mut telemetry = self.echo.as_ref().map(EchoStage::measure).unwrap_or_default();
		if self.agc_enabled {
			self.agc.apply(planes)?;
		}
		if self.limiter_enabled {
			telemetry.saturated = self.limiter.apply(planes)?;
		}
		self.telemetry = telemetry;
		Ok(telemetry)
	}

	/// Run the stages that work on bands.
	fn filter(&mut self, planes: &mut [&mut [f32]]) -> Result<(), Error> {
		let rate = self.limiter.rate;
		let n = rate.frame_samples();
		let mut scratch = [0.0; 960];
		let scratch = &mut scratch[..n * planes.len()];
		let banks = self.capture_banks.iter_mut();
		for ((plane, bands), bank) in planes.iter().zip(scratch.chunks_exact_mut(n)).zip(banks) {
			bank.analyze(plane, bands, self.high_pass_enabled)?;
		}
		if let Some(echo) = &mut self.echo {
			let mut clipped = [false; 2];
			for (clipped, plane) in clipped.iter_mut().zip(planes.iter()) {
				*clipped = api::clips(plane);
			}
			echo.cancel(scratch, n, clipped)?;
		}
		let stages = self.capture_banks.iter_mut().zip(&mut self.suppressors);
		for ((plane, bands), (bank, suppressor)) in planes.iter_mut().zip(scratch.chunks_exact_mut(n)).zip(stages) {
			if self.noise_suppression_enabled {
				suppressor.apply(rate, bands)?;
			}
			bank.combine(bands, plane)?;
		}
		Ok(())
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
