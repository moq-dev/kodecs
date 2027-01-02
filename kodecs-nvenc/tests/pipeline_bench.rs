//! GPU pipeline benchmark across `queue_depth = 1, 2, 4` for NVDEC decode, NVENC encode, and
//! zero-copy decode-to-encode transcode.
//!
//! Run on a Linux host with an NVIDIA GPU (in release mode for representative timings):
//!
//! ```sh
//! driver_dir=$(mktemp -d)
//! kodecs-nvenc/link-driver.sh "$driver_dir" libcuda.so.1 libnvidia-encode.so.1 libnvcuvid.so.1
//! LD_LIBRARY_PATH="$driver_dir" cargo test -p kodecs-nvenc --release --test pipeline_bench -- --ignored --nocapture
//! ```
//!
//! Override the measured frame count (default 240 after 60 warmup frames) with
//! `KODECS_NVENC_BENCH_FRAMES=<n>` and attach a label (such as `base` or `head`) with
//! `KODECS_NVENC_BENCH_LABEL=<name>`. Because this test uses only public APIs, it can also be
//! copied into a detached worktree of a base commit to run alternating base/head A/B rounds.
//!
//! Columns:
//! - `fps` and `frame_ms` (`1000 / fps`): steady-state throughput.
//! - `lat_mean_ms`, `lat_p50_ms`, `lat_p95_ms`: per-frame submit/decode-to-complete latency in ms.
//!   Higher `queue_depth` raises buffered latency when a caller fills the queue before receiving.

use std::{
	collections::VecDeque,
	num::{NonZeroU32, NonZeroUsize},
	sync::Arc,
	time::{Duration, Instant},
};

use cudarc::driver::CudaContext;
use kodecs_nvenc::{
	cuda::{self, Buffer, Size},
	decode::{self, Codec as DecodeCodec, Decoder, Picture},
	encode::{self, Codec as EncodeCodec, Color, Encoder, Force, Framerate, Preset, Profile, Rate},
};

const SIZE: Size = Size::new(1920, 1080);
const DEPTHS: [usize; 3] = [1, 2, 4];
const GOP: u32 = 60;
const WARMUP: usize = GOP as usize;
const DEFAULT_FRAMES: usize = 240;
const PATTERNS: usize = 8;

struct Stats {
	frames: usize,
	total: Duration,
	mean_lat: Duration,
	p50_lat: Duration,
	p95_lat: Duration,
}

impl Stats {
	fn compute(total: Duration, mut latencies: Vec<Duration>) -> Self {
		let frames = latencies.len();
		assert!(frames > 0, "no frames measured");
		latencies.sort_unstable();
		let sum: Duration = latencies.iter().copied().sum();
		let mean_lat = sum / u32::try_from(frames).expect("frame count fits u32");
		let p50_lat = latencies[frames / 2];
		let p95_lat = latencies[(frames - 1) * 95 / 100];
		Self {
			frames,
			total,
			mean_lat,
			p50_lat,
			p95_lat,
		}
	}

	fn print(&self, label: &str, workload: &str, depth: usize) {
		let secs = self.total.as_secs_f64();
		let fps = self.frames as f64 / secs;
		let frame_ms = secs * 1000.0 / self.frames as f64;
		let ms = |d: Duration| d.as_secs_f64() * 1000.0;
		println!(
			"| {label} | {workload} | {depth} | {} | {fps:.1} | {frame_ms:.3} | {:.3} | {:.3} | {:.3} |",
			self.frames,
			ms(self.mean_lat),
			ms(self.p50_lat),
			ms(self.p95_lat),
		);
	}
}

fn encode_config(depth: usize) -> encode::Config {
	let rate = Rate::Constant {
		bitrate: NonZeroU32::new(8_000_000).unwrap(),
		buffer: NonZeroU32::new(8_000_000).unwrap(),
	};
	let mut config = encode::Config::new(
		EncodeCodec::H264(Profile::High),
		SIZE,
		Framerate::new(NonZeroU32::new(60).unwrap(), NonZeroU32::MIN),
		rate,
		Color::BT709,
	);
	config.preset = Preset::P4;
	config.gop = Some(NonZeroU32::new(GOP).unwrap());
	config.queue_depth = NonZeroUsize::new(depth).unwrap();
	config
}

fn decode_config(depth: usize) -> decode::Config {
	let mut config = decode::Config::new(DecodeCodec::H264);
	config.queue_depth = NonZeroUsize::new(depth).unwrap();
	config
}

/// Fast moving horizontal-band NV12 pattern so generation is cheap even in debug builds while
/// giving the encoder real inter-frame motion to compress.
fn make_nv12(phase: usize) -> Vec<u8> {
	let width = SIZE.width as usize;
	let height = SIZE.height as usize;
	let luma_len = width * height;
	let chroma_len = luma_len / 2;
	let mut nv12 = vec![128u8; luma_len + chroma_len];
	for row in 0..height {
		let band = ((row + phase * 37) / 16) % 16;
		let y = 24u8.wrapping_add((band as u8) * 13);
		nv12[row * width..(row + 1) * width].fill(y);
	}
	for row in 0..height / 2 {
		let val = 80u8.wrapping_add((((row + phase * 19) / 12) % 8) as u8 * 12);
		nv12[luma_len + row * width..luma_len + (row + 1) * width].fill(val);
	}
	nv12
}

/// Pre-upload `count` distinct GPU buffers cycling through `patterns`.
fn upload_ring(cuda: &Arc<CudaContext>, patterns: &[Vec<u8>], count: usize) -> Vec<Arc<Buffer>> {
	(0..count)
		.map(|i| {
			let mut buffer = Buffer::new(cuda, SIZE).expect("allocate NV12 buffer");
			buffer.upload(&patterns[i % patterns.len()]).expect("upload NV12");
			Arc::new(buffer)
		})
		.collect()
}

/// Pre-encode `total` H.264 access units so decode benchmarks measure NVDEC rather than encoding.
fn prepare_stream(cuda: &Arc<CudaContext>, inputs: &[Arc<Buffer>], total: usize) -> Vec<Vec<u8>> {
	let mut encoder = Encoder::open(cuda, &encode_config(1)).expect("open setup encoder");
	let mut stream = Vec::with_capacity(total);
	for i in 0..total {
		encoder
			.submit(inputs[i % inputs.len()].clone(), Force::None)
			.expect("submit setup frame");
		let mut au = Vec::new();
		encoder
			.receive(&mut au)
			.expect("receive setup frame")
			.expect("setup AU");
		stream.push(au);
	}
	stream
}

fn bench_encode(cuda: &Arc<CudaContext>, patterns: &[Vec<u8>], depth: usize, frames: usize) -> Stats {
	// Keep one more buffer than the queue depth so every registration stays cached in NVENC.
	let inputs = upload_ring(cuda, patterns, depth + 1);
	let mut encoder = Encoder::open(cuda, &encode_config(depth)).expect("open encoder");
	let mut out = Vec::with_capacity(1 << 20);

	for i in 0..WARMUP {
		encoder
			.submit(inputs[i % inputs.len()].clone(), Force::None)
			.expect("warmup submit");
		if encoder.is_full() {
			out.clear();
			encoder
				.receive(&mut out)
				.expect("warmup receive")
				.expect("warmup frame");
		}
	}
	encoder.flush().expect("warmup flush");
	while encoder.receive(&mut out).expect("warmup drain").is_some() {
		out.clear();
	}

	let mut submitted = VecDeque::with_capacity(depth + 1);
	let mut latencies = Vec::with_capacity(frames);
	let start = Instant::now();
	for i in 0..frames {
		submitted.push_back(Instant::now());
		encoder
			.submit(inputs[i % inputs.len()].clone(), Force::None)
			.expect("bench submit");
		if encoder.is_full() {
			out.clear();
			encoder.receive(&mut out).expect("bench receive").expect("bench frame");
			latencies.push(submitted.pop_front().unwrap().elapsed());
		}
	}
	while let Some(t0) = submitted.pop_front() {
		out.clear();
		encoder.receive(&mut out).expect("drain receive").expect("drain frame");
		latencies.push(t0.elapsed());
	}
	let total = start.elapsed();
	assert_eq!(latencies.len(), frames);
	Stats::compute(total, latencies)
}

fn bench_decode(cuda: &Arc<CudaContext>, stream: &[Vec<u8>], depth: usize, frames: usize) -> Stats {
	let mut decoder = Decoder::open(cuda, &decode_config(depth)).expect("open decoder");
	let mut in_flight: VecDeque<Picture> = VecDeque::with_capacity(depth + 1);

	for (i, au) in stream[..WARMUP].iter().enumerate() {
		decoder.decode(au, i as u64).expect("warmup decode");
		while let Some(picture) = decoder.receive() {
			in_flight.push_back(picture);
			if in_flight.len() >= depth {
				let oldest = in_flight.pop_front().unwrap();
				oldest.buffer.address().expect("warmup sync");
			}
		}
	}
	decoder.flush().expect("warmup flush");
	while let Some(picture) = decoder.receive() {
		in_flight.push_back(picture);
	}
	while let Some(oldest) = in_flight.pop_front() {
		oldest.buffer.address().expect("warmup drain sync");
	}

	let mut submit_times = Vec::with_capacity(frames);
	let mut latencies = Vec::with_capacity(frames);
	let start = Instant::now();
	for (i, au) in stream[WARMUP..WARMUP + frames].iter().enumerate() {
		submit_times.push(Instant::now());
		decoder.decode(au, i as u64).expect("bench decode");
		while let Some(picture) = decoder.receive() {
			in_flight.push_back(picture);
			if in_flight.len() >= depth {
				let oldest = in_flight.pop_front().unwrap();
				oldest.buffer.address().expect("bench sync");
				latencies.push(submit_times[oldest.timestamp as usize].elapsed());
			}
		}
	}
	decoder.flush().expect("bench flush");
	while let Some(picture) = decoder.receive() {
		in_flight.push_back(picture);
	}
	while let Some(oldest) = in_flight.pop_front() {
		oldest.buffer.address().expect("drain sync");
		latencies.push(submit_times[oldest.timestamp as usize].elapsed());
	}
	let total = start.elapsed();
	assert_eq!(latencies.len(), frames);
	Stats::compute(total, latencies)
}

fn bench_transcode(cuda: &Arc<CudaContext>, stream: &[Vec<u8>], depth: usize, frames: usize) -> Stats {
	let mut decoder = Decoder::open(cuda, &decode_config(depth)).expect("open decoder");
	let mut encoder = Encoder::open(cuda, &encode_config(depth)).expect("open encoder");
	let mut out = Vec::with_capacity(1 << 20);

	for (i, au) in stream[..WARMUP].iter().enumerate() {
		decoder.decode(au, i as u64).expect("warmup decode");
		while let Some(picture) = decoder.receive() {
			encoder
				.submit(Arc::new(picture.buffer), Force::None)
				.expect("warmup transcode submit");
			if encoder.is_full() {
				out.clear();
				encoder
					.receive(&mut out)
					.expect("warmup receive")
					.expect("warmup frame");
			}
		}
	}
	decoder.flush().expect("warmup decode flush");
	while let Some(picture) = decoder.receive() {
		encoder
			.submit(Arc::new(picture.buffer), Force::None)
			.expect("warmup transcode submit");
		if encoder.is_full() {
			out.clear();
			encoder
				.receive(&mut out)
				.expect("warmup receive")
				.expect("warmup frame");
		}
	}
	encoder.flush().expect("warmup flush");
	while encoder.receive(&mut out).expect("warmup drain").is_some() {
		out.clear();
	}

	let mut submit_times = Vec::with_capacity(frames);
	let mut in_flight_ts: VecDeque<usize> = VecDeque::with_capacity(depth + 1);
	let mut latencies = Vec::with_capacity(frames);
	let start = Instant::now();
	for (i, au) in stream[WARMUP..WARMUP + frames].iter().enumerate() {
		submit_times.push(Instant::now());
		decoder.decode(au, i as u64).expect("bench decode");
		while let Some(picture) = decoder.receive() {
			in_flight_ts.push_back(picture.timestamp as usize);
			encoder
				.submit(Arc::new(picture.buffer), Force::None)
				.expect("bench transcode submit");
			if encoder.is_full() {
				out.clear();
				encoder.receive(&mut out).expect("bench receive").expect("bench frame");
				let ts = in_flight_ts.pop_front().unwrap();
				latencies.push(submit_times[ts].elapsed());
			}
		}
	}
	decoder.flush().expect("bench flush");
	while let Some(picture) = decoder.receive() {
		in_flight_ts.push_back(picture.timestamp as usize);
		encoder
			.submit(Arc::new(picture.buffer), Force::None)
			.expect("drain transcode submit");
		if encoder.is_full() {
			out.clear();
			encoder.receive(&mut out).expect("drain receive").expect("drain frame");
			let ts = in_flight_ts.pop_front().unwrap();
			latencies.push(submit_times[ts].elapsed());
		}
	}
	while let Some(ts) = in_flight_ts.pop_front() {
		out.clear();
		encoder.receive(&mut out).expect("final receive").expect("final frame");
		latencies.push(submit_times[ts].elapsed());
	}
	let total = start.elapsed();
	assert_eq!(latencies.len(), frames);
	Stats::compute(total, latencies)
}

#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC, NVENC, and its driver"]
fn pipeline_queue_depth_benchmark() {
	let frames = std::env::var("KODECS_NVENC_BENCH_FRAMES")
		.ok()
		.and_then(|v| v.parse::<usize>().ok())
		.filter(|&n| n > 0)
		.unwrap_or(DEFAULT_FRAMES);
	let label = std::env::var("KODECS_NVENC_BENCH_LABEL").unwrap_or_else(|_| "current".into());
	let cuda = cuda::open(0).expect("an NVIDIA GPU");

	let patterns: Vec<Vec<u8>> = (0..PATTERNS).map(make_nv12).collect();
	let setup_inputs = upload_ring(&cuda, &patterns, PATTERNS);
	let stream = prepare_stream(&cuda, &setup_inputs, WARMUP + frames);
	drop(setup_inputs);

	println!("NVDEC/NVENC pipeline benchmark ({SIZE}, warmup={WARMUP}, frames={frames}, label={label})");
	println!("| label | workload | depth | frames | fps | frame_ms | lat_mean_ms | lat_p50_ms | lat_p95_ms |");
	println!("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");

	for depth in DEPTHS {
		bench_decode(&cuda, &stream, depth, frames).print(&label, "decode_h264", depth);
	}
	for depth in DEPTHS {
		bench_encode(&cuda, &patterns, depth, frames).print(&label, "encode_h264", depth);
	}
	for depth in DEPTHS {
		bench_transcode(&cuda, &stream, depth, frames).print(&label, "transcode_h264", depth);
	}
}
