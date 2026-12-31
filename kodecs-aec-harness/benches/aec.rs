//! Check allocation counts with swole bench --out metrics.json -- -p kodecs-aec-harness --bench aec.
//! Every case keeps its filter state across calls, as a stream does.
#![forbid(unsafe_code)]
use kodecs_aec::{AudioProcessor, Channels, Config, FrameRate, Resampler, Stream, Telemetry};
use kodecs_aec_harness::scene::{convolve, room, speech};
use swole::bench;

const RATE: usize = 48000;
/// Frames of the call that repeat.
const FRAMES: usize = 400;

struct Duplex {
	dsp: AudioProcessor,
	render: Vec<f32>,
	capture: Vec<f32>,
	frame: usize,
	planes: [[[f32; 480]; 2]; 2],
}

impl Duplex {
	fn run(&mut self) -> Telemetry {
		let [render, [l, r]] = &mut self.planes;
		self.dsp.process_render(&[&render[0], &render[1]]).unwrap();
		self.dsp.process_capture(&mut [l, r]).unwrap()
	}
}

/// The same planes without the stages that a bypass leaves out.
fn bypassed(noise_suppression: bool) -> Duplex {
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut config = Config::render(stream).capture(stream);
	config.high_pass = noise_suppression;
	config.echo_cancellation = false;
	config.noise_suppression = noise_suppression;
	Duplex {
		dsp: AudioProcessor::new(config).unwrap(),
		render: speech(1, RATE, FRAMES * 480, 0.1),
		capture: speech(2, RATE, FRAMES * 480, 0.1),
		frame: 0,
		planes: [[[0.0; 480]; 2]; 2],
	}
}

fn without_echo_cancellation() -> Duplex {
	bypassed(true)
}

fn without_bands() -> Duplex {
	bypassed(false)
}

/// A stereo 48 kHz call, two seconds in, so that the filters have an echo path and adapt to it.
fn talking() -> Duplex {
	let render = speech(1, RATE, FRAMES * 480, 0.1);
	let capture = convolve(&render, &room(4, RATE, 960, 0.05, 0.5));
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut duplex = Duplex {
		dsp: AudioProcessor::new(Config::render(stream).capture(stream)).unwrap(),
		render,
		capture,
		frame: 0,
		planes: [[[0.0; 480]; 2]; 2],
	};
	for _ in 0..200 {
		talk(&mut duplex);
		duplex.run();
	}
	assert!(duplex.dsp.telemetry().erle_db > 10.0);
	duplex
}

/// The same stream after a second of digital silence, where a decaying value would sit at a
/// subnormal if nothing kept it from that.
fn silent() -> Duplex {
	let mut duplex = talking();
	for _ in 0..100 {
		mute(&mut duplex);
		duplex.run();
	}
	duplex
}

/// The same stream after a minute of a muted microphone while render goes on.
fn unheard() -> Duplex {
	let mut duplex = talking();
	for _ in 0..6000 {
		listen(&mut duplex);
		duplex.run();
	}
	duplex
}

fn talk(duplex: &mut Duplex) {
	let at = 480 * duplex.frame;
	for (planes, signal) in duplex.planes.iter_mut().zip([&duplex.render, &duplex.capture]) {
		planes[0].copy_from_slice(&signal[at..at + 480]);
		planes[1] = planes[0];
	}
	duplex.frame = (duplex.frame + 1) % FRAMES;
}

fn mute(duplex: &mut Duplex) {
	duplex.planes = [[[0.0; 480]; 2]; 2];
}

fn listen(duplex: &mut Duplex) {
	talk(duplex);
	duplex.planes[1] = [[0.0; 480]; 2];
}

#[bench(setup = talking, before = talk)]
fn stereo_quantum(duplex: &mut Duplex) -> Telemetry {
	duplex.run()
}

#[bench(setup = silent, before = mute)]
fn silence_after_signal(duplex: &mut Duplex) -> Telemetry {
	duplex.run()
}

#[bench(setup = unheard, before = listen)]
fn muted_microphone(duplex: &mut Duplex) -> Telemetry {
	duplex.run()
}

#[bench(setup = without_echo_cancellation, before = talk)]
fn no_echo_cancellation(duplex: &mut Duplex) -> Telemetry {
	duplex.run()
}

#[bench(setup = without_bands, before = talk)]
fn gain_and_limiter_only(duplex: &mut Duplex) -> Telemetry {
	duplex.run()
}

fn resamplers() -> (Resampler, Resampler, [f32; 480]) {
	(
		Resampler::downsample(FrameRate::Khz48),
		Resampler::upsample(FrameRate::Khz48),
		[0.5; 480],
	)
}

#[bench(setup = resamplers)]
fn resample_quantum((down, up, full): &mut (Resampler, Resampler, [f32; 480])) -> f32 {
	let mut low = [0.0; 160];
	down.process(full, &mut low).unwrap();
	up.process(&low, full).unwrap();
	full[0]
}

fn main() {
	swole::main();
}
