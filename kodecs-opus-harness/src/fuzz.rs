//! The fuzz target bodies, enabled by the `fuzz` feature, and their seeds.
//!
//! Each target drives kodecs-opus and C libopus 1.6.1, the release it ports, through the same
//! calls and asserts the two agree on every result, final range, sample's bits, and packet
//! byte. The bodies live here rather than in `fuzz/fuzz_targets/` so `just test` replays the
//! committed regressions on stable. See `fuzz/README.md` for the workflow, and [`decode`] and
//! [`encode`] for their input formats.

use std::fmt::Debug;
use std::sync::OnceLock;

use kodecs_opus::{SampleRate, packet};

use crate::stream::{Mode, SPECS, Source, Spec, self_delimited};
use crate::{
	Application, Decode, DecoderConfig, Diff, Encode, EncoderConfig, Error, Implementation, InbandFec, MAX_FRAME,
	Mapping, Signal, Version, libopus,
};

/// One fuzz target body.
pub type Target = fn(&[u8]);

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("opus_decode", decode), ("opus_encode", encode)];

/// The rates Opus codes, which a setup byte picks from.
const RATES: [u32; 5] = [48_000, 24_000, 16_000, 12_000, 8_000];

/// How many layouts [`mapping`] picks from.
const LAYOUTS: u8 = 8;

/// The output gains a decoder starts with, in Q7.8 dB, the extremes included.
const GAINS: [i16; 5] = [0, -256, 1536, i16::MIN, i16::MAX];

/// The fuzzer's input, consumed from the front.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
	fn byte(&mut self) -> Option<u8> {
		let (&byte, rest) = self.0.split_first()?;
		self.0 = rest;
		Some(byte)
	}

	/// Up to `len` bytes, fewer at the input's end.
	fn bytes(&mut self, len: usize) -> &'a [u8] {
		let (head, tail) = self.0.split_at(len.min(self.0.len()));
		self.0 = tail;
		head
	}
}

/// The layouts a selector byte picks from: moq-audio's family 0 and 1 (5.1 and 7.1) mappings,
/// and others multistream allows: a silent channel and a stream mapped twice, and 8 channels as
/// 8 mono streams or as 4 stereo ones, permuted around a silent channel.
fn mapping(selector: u8) -> Mapping {
	match selector % LAYOUTS {
		0 => Mapping::family0(1).unwrap(),
		1 => Mapping::family0(2).unwrap(),
		// Family 1 5.1, as libopus's surround encoder lays it out.
		2 => Mapping {
			streams: 4,
			coupled: 2,
			table: vec![0, 4, 1, 2, 3, 5],
		},
		// Two mono streams.
		3 => Mapping {
			streams: 2,
			coupled: 0,
			table: vec![0, 1],
		},
		4 => Mapping {
			streams: 1,
			coupled: 1,
			table: vec![1, 255, 0, 1],
		},
		// Family 1 7.1.
		5 => Mapping {
			streams: 5,
			coupled: 3,
			table: vec![0, 6, 1, 2, 3, 4, 5, 7],
		},
		6 => Mapping {
			streams: 8,
			coupled: 0,
			table: (0..8).collect(),
		},
		_ => Mapping {
			streams: 4,
			coupled: 4,
			table: vec![7, 6, 255, 4, 3, 2, 1, 0],
		},
	}
}

/// Samples per channel a room byte gives a decode: 0 for `default`, then 1 to 96 times 2.5 ms
/// (to 240 ms, past the 120 ms limit), then 1 to 159 samples, mostly no multiple of 2.5 ms.
fn room(byte: u8, sample_rate: u32, default: usize) -> usize {
	match byte {
		0 => default,
		1..=96 => usize::from(byte) * sample_rate as usize / 400,
		_ => usize::from(byte - 96),
	}
}

/// The byte `room` reads as `samples`, when one does.
fn room_byte(samples: usize, sample_rate: u32) -> u8 {
	let unit = sample_rate as usize / 400;
	assert!(
		samples.is_multiple_of(unit),
		"{samples} samples are no multiple of 2.5 ms"
	);
	u8::try_from(samples / unit)
		.ok()
		.filter(|units| (1..=96).contains(units))
		.unwrap_or_else(|| panic!("no room byte spans {samples} samples"))
}

/// Decode what `data` asks through kodecs-opus and C libopus 1.6.1, and panic if they
/// disagree on a result, a final range, or a sample's bits.
///
/// The first byte picks the layout and the second the output rate (low 3 bits), whether C decodes
/// mono or stereo with its single-stream decoder (bit 3), and the starting gain (high 4). Each record after them starts with an op byte, by its value mod 8 (with bit 3
/// selecting signed 16-bit PCM instead of float on loss and packet ops):
///
/// - 0: reset.
/// - 1: set the gain to the next two bytes, a little-endian `i16`.
/// - 2: a lost packet, concealing as many samples as the next byte's `room` gives, or the last
///   packet's duration for 0 (20 ms before any packet).
/// - 3 to 7: a packet, decoded into as many samples as the next byte's `room` gives, or 120 ms
///   for 0, then a little-endian 16-bit length and that many bytes. Bit 4 requests
///   FEC with a gap of 1 to 48 units of 2.5 ms, at least as long as the carrier unless C runs its
///   single-stream decoder.
///
/// Bit 5 of a loss or packet op adds a sample to the output of more than one channel, which
/// kodecs-opus must refuse, and C cannot be asked for. The [`packet`] module
/// must read every packet as C does, too.
pub fn decode(data: &[u8]) {
	let mut input = Input(data);
	let (Some(layout), Some(setup)) = (input.byte(), input.byte()) else {
		return;
	};
	let config = DecoderConfig {
		sample_rate: RATES[usize::from(setup & 7) % RATES.len()],
		mapping: mapping(layout),
		gain: GAINS[usize::from(setup >> 4) % GAINS.len()],
	};
	let rate = config.sample_rate;
	let channels = config.mapping.table.len();
	let mut ours = Implementation::KodecsOpus.decoder(&config).unwrap();
	let library = Implementation::Libopus(Version::V1_6_1).libopus().unwrap();
	let single = setup & 8 != 0 && Mapping::family0(channels as u8).is_ok_and(|family0| family0 == config.mapping);
	let mut theirs = if single {
		library.single_decoder(rate, channels as u8, config.gain)
	} else {
		library.decoder(&config)
	}
	.unwrap();
	// Room for 240 ms, so a decode can ask for more than the 120 ms either writes.
	let mut ours_pcm = vec![0.0; 2 * MAX_FRAME * channels + 1];
	let mut theirs_pcm = ours_pcm.clone();
	let mut ours_i16 = vec![0i16; 2 * MAX_FRAME * channels + 1];
	let mut theirs_i16 = ours_i16.clone();
	let mut last = None;
	let mut index = 0;
	while let Some(op) = input.byte() {
		match op % 8 {
			0 => assert_eq!(ours.reset(), theirs.reset(), "reset {index} differs"),
			1 => {
				let Some(gain) = input.bytes(2).try_into().ok().map(i16::from_le_bytes) else {
					break;
				};
				assert_eq!(ours.set_gain(gain), theirs.set_gain(gain), "gain {gain} differs");
			}
			kind => {
				let Some(room_byte) = input.byte() else {
					break;
				};
				let (packet, room) = if kind == 2 {
					let default = last.unwrap_or(rate as usize / 50);
					(&[][..], room(room_byte, rate, default))
				} else {
					let Some(len) = input.bytes(2).try_into().ok().map(u16::from_le_bytes) else {
						break;
					};
					let packet = input.bytes(len.into());
					inspect(library, packet, SampleRate::try_from(rate).unwrap());
					(packet, room(room_byte, rate, MAX_FRAME))
				};
				let integer = op & 8 != 0;
				let fec = kind != 2 && op & 16 != 0;
				// C's multistream decoder checks the entire carrier fits before attempting recovery,
				// even of one stream.
				let room = if fec {
					let unit = rate as usize / 400;
					let least = if single { None } else { crate::duration(packet, rate) };
					room.next_multiple_of(unit).max(least.unwrap_or(unit)).min(48 * unit)
				} else {
					room
				};
				let run = |decoder: &mut dyn Decode, float: &mut [f32], int: &mut [i16], len: usize| {
					let pcm = &mut float[..len];
					let pcm_i16 = &mut int[..len];
					match (kind == 2, fec, integer) {
						(true, _, true) => decoder.conceal_i16(pcm_i16),
						(true, _, false) => decoder.conceal(pcm),
						(_, true, true) => decoder.decode_fec_i16(packet, pcm_i16),
						(_, true, false) => decoder.decode_fec(packet, pcm),
						(_, _, true) => decoder.decode_i16(packet, pcm_i16),
						(_, _, false) => decoder.decode(packet, pcm),
					}
				};
				let len = room * channels;
				if op & 32 != 0 && channels > 1 && (kind == 2 || !packet.is_empty()) {
					let result = run(ours.as_mut(), &mut ours_pcm, &mut ours_i16, len + 1);
					assert_eq!(result, Err(Error::BadArg), "packet {index} filled part of a sample");
					continue;
				}
				let ours_result = run(ours.as_mut(), &mut ours_pcm, &mut ours_i16, len);
				// Empty packets and oversized losses advance C but must leave Rust untouched.
				if kind != 2 && packet.is_empty() {
					assert_eq!(ours_result, Err(Error::InvalidPacket));
					continue;
				}
				if kind == 2 && room > 48 * (rate as usize / 400) {
					assert_eq!(ours_result, Err(Error::BadArg));
					continue;
				}
				let theirs_result = run(&mut theirs, &mut theirs_pcm, &mut theirs_i16, len);
				assert_eq!(ours_result, theirs_result, "packet {index} decoded differently");
				if let Ok(samples) = ours_result {
					assert_eq!(
						ours.final_range(),
						theirs.final_range(),
						"packet {index}'s final range differs"
					);
					let len = samples * channels;
					if integer {
						assert_eq!(
							&ours_i16[..len],
							&theirs_i16[..len],
							"packet {index}'s i16 output differs"
						);
					} else {
						let diff = Diff::new(&theirs_pcm[..len], &ours_pcm[..len]);
						assert!(diff.exact(), "packet {index}'s output differs: {diff}");
					}
					if !packet.is_empty() {
						last = Some(samples);
					}
				}
				index += 1;
			}
		}
	}
}

/// Panic if kodecs-opus reads `packet`'s framing, in-band FEC, or frame duration unlike C.
fn inspect(library: &libopus::Library, packet: &[u8], rate: SampleRate) {
	assert_eq!(
		packet::frame_sizes(packet),
		library.frame_sizes(packet),
		"frame sizes differ"
	);
	assert_eq!(
		packet::has_lbrr(packet),
		library.has_lbrr(packet),
		"in-band FEC differs"
	);
	assert_eq!(
		packet::samples_per_frame(packet, rate),
		library.samples_per_frame(packet, rate),
		"frame durations differ"
	);
}

/// Bitrates a byte picks: an edge for the first 12 values, then that many kbit/s.
fn bitrate(byte: u8) -> u32 {
	const EDGES: [u32; 12] = [
		0,
		1,
		499,
		500,
		6_000,
		8_000,
		300_000,
		750_000,
		1_000_000,
		i32::MAX as u32,
		i32::MAX as u32 + 1,
		u32::MAX,
	];
	EDGES.get(usize::from(byte)).copied().unwrap_or(u32::from(byte) * 1_000)
}

/// What an encode op's source byte picks for its input's low 4 bits, below 8.
const SOURCES: [Source; 8] = [
	Source::Speech,
	Source::Music,
	Source::Tone,
	Source::Impulse,
	Source::Noise,
	Source::Dc,
	Source::HardPan,
	Source::PhaseInvert,
];

/// Frame durations in 2.5 ms units: every one Opus codes, then 7.5 ms, nothing, and 122.5 ms,
/// which it doesn't.
const FRAMES: [usize; 12] = [1, 2, 4, 8, 16, 24, 32, 40, 48, 3, 0, 49];

/// Bytes an encode may write: 6 frames of the largest, the most one packet holds.
const MAX_PACKET: usize = 1276 * 6;

/// Seconds of each synthetic source an encode op reads from, looping.
const SYNTHETIC_SECONDS: usize = 3;

/// The synthetic `source` at the rate and channel count `config` has, generated once a process.
fn synthetic(config: &EncoderConfig, rate: usize, source: usize) -> &'static [f32] {
	static CACHE: [OnceLock<Vec<f32>>; RATES.len() * 2 * SOURCES.len()] =
		[const { OnceLock::new() }; RATES.len() * 2 * SOURCES.len()];
	let channel = usize::from(config.channels - 1);
	CACHE[(rate * 2 + channel) * SOURCES.len() + source].get_or_init(|| {
		Spec {
			name: "fuzz",
			encoder: *config,
			frame: 0,
			source: SOURCES[source],
			seconds: SYNTHETIC_SECONDS,
			mode: Mode::Celt,
		}
		.pcm()
	})
}

/// Fill `pcm` with `frame` samples per channel of the input a source byte picks, from sample
/// `at` of synthetic sources. Its low 4 bits pick a `SOURCES` entry, or for 8 on, a count `n`
/// from the next byte and then up to `2 * (n + 1)` bytes of little-endian `i16` samples,
/// repeated. Its high 4 bits scale or overwrite it: 4 to 7 with infinities, NaNs, or both, and 15
/// with one NaN.
fn fill(pcm: &mut Vec<f32>, input: &mut Input, config: &EncoderConfig, rate: usize, at: usize, frame: usize) -> bool {
	let Some(source) = input.byte() else {
		return false;
	};
	let channels = usize::from(config.channels);
	pcm.clear();
	match usize::from(source & 15) {
		index @ 0..8 => {
			let stream = synthetic(config, rate, index);
			let len = stream.len() / channels;
			let start = at % (len - frame);
			pcm.extend_from_slice(&stream[start * channels..(start + frame) * channels]);
		}
		_ => {
			let Some(count) = input.byte() else {
				return false;
			};
			let raw = input.bytes(2 * (usize::from(count) + 1));
			let samples = raw
				.as_chunks()
				.0
				.iter()
				.map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0);
			pcm.extend(samples.cycle().take(frame * channels));
			pcm.resize(frame * channels, 0.0);
		}
	}
	match source >> 4 {
		4 => pcm.iter_mut().take(1).for_each(|x| *x = f32::INFINITY),
		5 => pcm.iter_mut().rev().step_by(7).for_each(|x| *x = f32::NEG_INFINITY),
		6 => pcm.iter_mut().step_by(7).for_each(|x| *x = f32::NAN),
		7 => pcm
			.iter_mut()
			.zip(
				[f32::INFINITY, 0.5, f32::NEG_INFINITY, f32::NAN, -0.0]
					.into_iter()
					.cycle(),
			)
			.for_each(|(x, edge)| *x = edge),
		8 => pcm.iter_mut().for_each(|x| *x *= 1e-3),
		9 => pcm.iter_mut().for_each(|x| *x *= 1e-6),
		10 => pcm.iter_mut().for_each(|x| *x *= 8.0),
		11 => pcm.iter_mut().for_each(|x| *x *= 1_000.0),
		12 => pcm.fill(0.0),
		13 => pcm.fill(-0.0),
		14 => pcm.iter_mut().for_each(|x| *x *= f32::MIN_POSITIVE),
		15 => {
			if let Some(first) = pcm.first_mut() {
				*first = f32::NAN;
			}
		}
		_ => {}
	}
	true
}

/// Fill `pcm` with signed 16-bit PCM matching [`fill`]'s source byte: synthetic sources quantized
/// to `i16` or raw little-endian `i16` samples, scaled by the high 4 bits.
fn fill_i16(
	pcm: &mut Vec<i16>,
	input: &mut Input,
	config: &EncoderConfig,
	rate: usize,
	at: usize,
	frame: usize,
) -> bool {
	let Some(source) = input.byte() else {
		return false;
	};
	let channels = usize::from(config.channels);
	pcm.clear();
	match usize::from(source & 15) {
		index @ 0..8 => {
			let stream = synthetic(config, rate, index);
			let len = stream.len() / channels;
			let start = at % (len - frame);
			pcm.extend(
				stream[start * channels..(start + frame) * channels]
					.iter()
					.map(|&s| (s * 32768.0).clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16),
			);
		}
		_ => {
			let Some(count) = input.byte() else {
				return false;
			};
			let raw = input.bytes(2 * (usize::from(count) + 1));
			let samples = raw.as_chunks().0.iter().map(|&pair| i16::from_le_bytes(pair));
			pcm.extend(samples.cycle().take(frame * channels));
			pcm.resize(frame * channels, 0);
		}
	}
	match source >> 4 {
		8 => pcm.iter_mut().for_each(|x| *x >>= 10),
		9 => pcm.iter_mut().for_each(|x| *x >>= 14),
		10 => pcm.iter_mut().for_each(|x| *x = x.saturating_mul(8)),
		12 => pcm.fill(0),
		13 => pcm.fill(i16::MIN),
		14 => pcm.fill(i16::MAX),
		_ => {}
	}
	true
}

/// An encoder of each codec, or `None` when both refuse `config` alike.
fn encoders(config: &EncoderConfig, policy: InbandFec, loss: u8) -> Option<(Box<dyn Encode>, libopus::Encoder)> {
	let library = Implementation::Libopus(Version::V1_6_1).libopus().unwrap();
	match (Implementation::KodecsOpus.encoder(config), library.encoder(config)) {
		(Ok(mut ours), Ok(mut theirs)) => {
			for encoder in [ours.as_mut(), &mut theirs] {
				encoder.set_inband_fec(policy).unwrap();
				encoder.set_packet_loss_perc(loss).unwrap();
			}
			Some((ours, theirs))
		}
		(ours, theirs) => {
			assert_eq!(ours.err(), theirs.err(), "creating {config:?} differs");
			None
		}
	}
}

/// Call `f` on both encoders, and panic if they return different results.
fn both<T: PartialEq + Debug>(
	ours: &mut dyn Encode,
	theirs: &mut dyn Encode,
	what: &str,
	op: usize,
	mut f: impl FnMut(&mut dyn Encode) -> T,
) -> T {
	let expected = f(theirs);
	assert_eq!(f(ours), expected, "op {op}: {what} differs");
	expected
}

/// Encode what `data` asks through kodecs-opus and C libopus 1.6.1, and panic if they
/// disagree on a result, a packet byte, a final range, or a getter; then decode each packet
/// through both and panic if that fails or disagrees.
///
/// The first byte picks the rate (low 3 bits), channels (bit 3), application (bit 4), DTX (bit
/// 5), and signal (top 2), the second the `bitrate`, and the third how many 20 ms into the
/// synthetic sources input starts. Each record after them starts with an op byte, by its value
/// mod 8:
///
/// - 0: set the `bitrate` the next byte picks.
/// - 1: set the signal the next byte picks.
/// - 2: set DTX to bit 3, or if bit 4 is set, choose an FEC policy with the high
///   bits and set the loss percentage to the next byte (invalid values included).
/// - 3: reset.
/// - 4, 5, 7: encode a float frame whose duration bits 3 on pick from `FRAMES`, from the input a
///   source byte picks (`fill`), into as many bytes as the next byte gives: by its low 2 bits,
///   1 to 4 for 0, 5 to 68 for 1, else 7656. For 3, the next 2 bits may take the frame's last
///   sample away (1) or add one (2), which leaves part of a frame.
/// - 6: encode a signed 16-bit PCM frame the same way (`fill_i16`) and decode it through `decode_i16`.
///
/// libopus 1.6.1 forces mono for good after a delayed stereo to mono switch, a divergence
/// kodecs-opus keeps (`tests/encode_mono_latch.rs`), so it is undone before each encode. It also
/// latches on a frame of infinite energy (`tests/encode_energy_latch.rs`), so only kodecs-opus's
/// packet for one is checked, by decoding it, and both encoders then start over.
pub fn encode(data: &[u8]) {
	let mut input = Input(data);
	let (Some(setup), Some(bitrate_byte), Some(start)) = (input.byte(), input.byte(), input.byte()) else {
		return;
	};
	let rate = usize::from(setup & 7) % RATES.len();
	let mut config = EncoderConfig {
		sample_rate: RATES[rate],
		channels: 1 + (setup >> 3 & 1),
		application: [Application::Voip, Application::Audio][usize::from(setup >> 4 & 1)],
		signal: [Signal::Auto, Signal::Voice, Signal::Music][usize::from(setup >> 6) % 3],
		dtx: setup >> 5 & 1 == 1,
		bitrate: bitrate(bitrate_byte),
	};
	let (mut policy, mut loss) = (InbandFec::Off, 0);
	let Some((mut ours_encoder, mut theirs_encoder)) = encoders(&config, policy, loss) else {
		return;
	};
	let decoder = DecoderConfig {
		sample_rate: config.sample_rate,
		mapping: Mapping::family0(config.channels).unwrap(),
		gain: 0,
	};
	let mut ours_decoder = Implementation::KodecsOpus.decoder(&decoder).unwrap();
	let mut theirs_decoder = Implementation::Libopus(Version::V1_6_1).decoder(&decoder).unwrap();

	let channels = usize::from(config.channels);
	let unit = config.sample_rate as usize / 400;
	let mut pcm = Vec::new();
	let mut pcm_i16 = Vec::new();
	let (mut ours_packet, mut theirs_packet) = (vec![0; MAX_PACKET], vec![0; MAX_PACKET]);
	let mut ours_pcm = vec![0.0; MAX_FRAME * channels];
	let mut theirs_pcm = ours_pcm.clone();
	let mut ours_i16 = vec![0i16; MAX_FRAME * channels];
	let mut theirs_i16 = ours_i16.clone();
	// Where synthetic input continues from, in samples per channel.
	let mut at = usize::from(start) * config.sample_rate as usize / 50;
	// Four seconds of audio an input at most, so a long one stays well inside libFuzzer's
	// per-input timeout; the seeds encode under three.
	let end = at + 4 * config.sample_rate as usize;
	let mut op = 0;
	while let Some(byte) = input.byte() {
		let (ours, theirs) = (ours_encoder.as_mut(), &mut theirs_encoder);
		let mut diverged = false;
		match byte % 8 {
			0 => {
				let Some(choice) = input.byte() else {
					return;
				};
				let bitrate = bitrate(choice);
				if both(ours, theirs, "set_bitrate", op, |encoder| encoder.set_bitrate(bitrate)).is_ok() {
					config.bitrate = bitrate;
				}
			}
			1 => {
				let Some(choice) = input.byte() else {
					return;
				};
				config.signal = [Signal::Auto, Signal::Voice, Signal::Music][usize::from(choice) % 3];
				both(ours, theirs, "set_signal", op, |encoder| {
					encoder.set_signal(config.signal)
				})
				.unwrap();
			}
			2 if byte & 16 != 0 => {
				let Some(percent) = input.byte() else {
					return;
				};
				policy = [InbandFec::Off, InbandFec::On, InbandFec::ExceptMusic][usize::from(byte >> 5) % 3];
				both(ours, theirs, "set_inband_fec", op, |encoder| {
					encoder.set_inband_fec(policy)
				})
				.unwrap();
				let set = both(ours, theirs, "set_packet_loss_perc", op, |encoder| {
					encoder.set_packet_loss_perc(percent)
				});
				if set.is_ok() {
					loss = percent;
				}
			}
			2 => {
				config.dtx = byte >> 3 & 1 == 1;
				both(ours, theirs, "set_dtx", op, |encoder| encoder.set_dtx(config.dtx)).unwrap();
			}
			3 => {
				both(ours, theirs, "reset", op, |encoder| encoder.reset()).unwrap();
			}
			kind => {
				let integer = kind == 6;
				let frame = FRAMES[usize::from(byte >> 3) % FRAMES.len()] * unit;
				if at + frame > end {
					return;
				}
				let filled = if integer {
					fill_i16(&mut pcm_i16, &mut input, &config, rate, at, frame)
				} else {
					fill(&mut pcm, &mut input, &config, rate, at, frame)
				};
				if !filled {
					return;
				}
				let Some(room) = input.byte() else {
					return;
				};
				match room & 15 {
					0b01_11 => {
						pcm.pop();
						pcm_i16.pop();
					}
					0b10_11 => {
						pcm.push(0.0);
						pcm_i16.push(0);
					}
					_ => {}
				}
				let room = match room & 3 {
					0 => 1 + usize::from(room >> 2) % 4,
					1 => 5 + usize::from(room >> 2),
					_ => MAX_PACKET,
				};
				at += frame;
				theirs.unforce_channels().unwrap();
				let (expected, actual) = if integer {
					(
						theirs.encode_i16(&pcm_i16, &mut theirs_packet[..room]),
						ours.encode_i16(&pcm_i16, &mut ours_packet[..room]),
					)
				} else {
					(
						theirs.encode(&pcm, &mut theirs_packet[..room]),
						ours.encode(&pcm, &mut ours_packet[..room]),
					)
				};
				diverged = !integer && pcm.iter().map(|x| x * x).sum::<f32>() == f32::INFINITY;
				if !diverged {
					assert_eq!(
						actual, expected,
						"op {op}: encoding {frame} samples into {room} bytes differs"
					);
				}
				if let Ok(len) = actual {
					let packet = &ours_packet[..len];
					if !diverged {
						assert_eq!(packet, &theirs_packet[..len], "op {op}: packets differ");
						both(ours, theirs, "final_range", op, |encoder| encoder.final_range()).unwrap();
					}

					if integer {
						let decoded = theirs_decoder.decode_i16(packet, &mut theirs_i16);
						assert_eq!(decoded, Ok(frame), "op {op}: C libopus decodes its i16 packet wrong");
						assert_eq!(
							ours_decoder.decode_i16(packet, &mut ours_i16),
							decoded,
							"op {op}: decoding the i16 packet differs"
						);
						assert_eq!(
							&ours_i16[..frame * channels],
							&theirs_i16[..frame * channels],
							"op {op}: the packet's i16 decoded output differs"
						);
					} else {
						let decoded = theirs_decoder.decode(packet, &mut theirs_pcm);
						assert_eq!(decoded, Ok(frame), "op {op}: C libopus decodes its packet wrong");
						assert_eq!(
							ours_decoder.decode(packet, &mut ours_pcm),
							decoded,
							"op {op}: decoding the packet differs"
						);
						let differs = ours_pcm[..frame * channels]
							.iter()
							.zip(&theirs_pcm[..frame * channels])
							.position(|(a, b)| a.to_bits() != b.to_bits());
						assert_eq!(differs, None, "op {op}: the packet's decoded output differs");
					}
					assert_eq!(
						ours_decoder.final_range(),
						ours.final_range(),
						"op {op}: the decoder's final range differs from the encoder's"
					);
				}
			}
		}
		if diverged {
			(ours_encoder, theirs_encoder) =
				encoders(&config, policy, loss).expect("these settings were accepted before");
		}
		let (ours, theirs) = (ours_encoder.as_mut(), &mut theirs_encoder);
		let getters = both(ours, theirs, "getters", op, |encoder| {
			(encoder.bitrate(), encoder.in_dtx(), encoder.lookahead())
		});
		assert!(matches!(getters, (Ok(_), Ok(_), Ok(_))), "op {op}: {getters:?}");
		op += 1;
	}
}

/// An `opus_decode` seed decoding `packets`, each `duration` samples at 48 kHz, on layout
/// `selector`: the first packet lost before any decodes, isolated losses, one packet given too
/// little room, one given part of a sample, a reset, and gains up to `i16::MAX`. For C's `single`
/// stream decoder, FEC recovers only the last half of each gap.
fn decode_seed<'a>(selector: u8, single: bool, duration: usize, packets: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
	// 48 kHz, no gain.
	let mut data = vec![selector, u8::from(single) << 3];
	for (index, packet) in packets.enumerate() {
		// Interleave signed 16-bit and float decodes, including around the gain change and reset.
		let integer = u8::from(index % 3 == 1 || (32..40).contains(&index)) << 3;
		match index {
			// Concealed for the packet's duration.
			0 => data.extend_from_slice(&[2 | integer, room_byte(duration, 48_000)]),
			_ if index % 9 == 4 => data.extend_from_slice(&[2 | integer, 0]),
			_ if index % 9 == 1 => continue,
			_ => {
				match index {
					24 => data.push(0),
					32 => data.extend([1].into_iter().chain(i16::MAX.to_le_bytes())),
					48 => data.extend([1].into_iter().chain((-256i16).to_le_bytes())),
					_ => {}
				}
				// Room for 2.5 ms, too little for all but the shortest packets.
				let room = if index == 16 { 1 } else { 0 };
				if index % 9 == 2 {
					let gap = if single { duration / 2 } else { duration };
					data.extend_from_slice(&[3 | 16 | ((index as u8 & 1) << 3), room_byte(gap, 48_000)]);
					data.extend_from_slice(&u16::try_from(packet.len()).unwrap().to_le_bytes());
					data.extend_from_slice(packet);
				}
				let part = u8::from(index == 21) << 5;
				data.extend_from_slice(&[3 | integer | part, room]);
				data.extend_from_slice(&u16::try_from(packet.len()).unwrap().to_le_bytes());
				data.extend_from_slice(packet);
			}
		}
	}
	data
}

/// Seeds for each target, keyed by name.
///
/// `opus_decode` gets up to 64 packets of every reference stream from 1.6 s on, and of mono
/// CELT repeated into each 8-stream layout, as `decode_seed` frames them. Where the window
/// ends depends on the stream's packet duration and length; for the speech streams it reaches
/// past the silence at 2 s, where DTX streams switch to comfort noise.
///
/// `opus_encode` gets 48 frames of every mono and stereo reference stream's settings and input
/// from 1.6 s on, which reach the speech's silence at 2 s for frames of 20 ms or more, with a
/// bitrate, signal, and DTX change, a quiet frame, non-finite frames, partial ones, and a reset.
pub fn seeds() -> Vec<(&'static str, String, Vec<u8>)> {
	let mut seeds = Vec::new();
	let window = |spec: &Spec| {
		let stream = spec.reference();
		let start = stream.packets.len() * 16 / (spec.seconds * 10);
		let duration = spec.frame * 48_000 / spec.encoder.sample_rate as usize;
		(stream, duration, stream.packets.iter().skip(start).take(64))
	};
	for spec in SPECS {
		let (stream, duration, packets) = window(spec);
		let selector = (0..LAYOUTS)
			.find(|&selector| mapping(selector) == stream.mapping)
			.unwrap_or_else(|| panic!("no fuzz layout decodes {spec}"));
		let data = decode_seed(selector, false, duration, packets.map(Vec::as_slice));
		seeds.push(("opus_decode", spec.name.to_string(), data));
		if spec.name == "silk-wb-stereo" || spec.name == "hybrid-fb" {
			let mut encoder = Implementation::Libopus(Version::V1_6_1).encoder(&spec.encoder).unwrap();
			encoder.set_inband_fec(InbandFec::On).unwrap();
			encoder.set_packet_loss_perc(15).unwrap();
			let mut packet = [0; 1276];
			let protected: Vec<_> = spec
				.pcm()
				.chunks_exact(spec.frame * usize::from(spec.encoder.channels))
				.take(32)
				.map(|input| {
					let len = encoder.encode(input, &mut packet).unwrap();
					packet[..len].to_vec()
				})
				.collect();
			for (single, name) in [(false, "fec"), (true, "fec-single")] {
				let data = decode_seed(selector, single, duration, protected.iter().map(Vec::as_slice));
				seeds.push(("opus_decode", format!("{}-{name}", spec.name), data));
			}
		}
	}
	let celt = SPECS.iter().find(|spec| spec.name == "celt-fb").unwrap();
	for (selector, name) in [(6, "8-mono"), (7, "8-stereo")] {
		let (_, duration, packets) = window(celt);
		let packets: Vec<Vec<u8>> = packets
			.map(|packet| {
				[
					self_delimited(packet).repeat(usize::from(mapping(selector).streams) - 1),
					packet.clone(),
				]
				.concat()
			})
			.collect();
		let data = decode_seed(selector, false, duration, packets.iter().map(Vec::as_slice));
		seeds.push(("opus_decode", name.to_string(), data));
	}

	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let config = spec.encoder;
		let rate = RATES.iter().position(|&rate| rate == config.sample_rate).unwrap();
		let signal = [Signal::Auto, Signal::Voice, Signal::Music]
			.iter()
			.position(|&signal| signal == config.signal)
			.unwrap();
		let setup = rate as u8
			| (config.channels - 1) << 3
			| u8::from(config.application == Application::Audio) << 4
			| u8::from(config.dtx) << 5
			| (signal as u8) << 6;
		let kbits = u8::try_from(config.bitrate / 1_000).unwrap();
		assert_eq!(bitrate(kbits), config.bitrate, "no bitrate byte picks {spec}'s");
		let mut data = vec![setup, kbits, 80];
		let unit = config.sample_rate as usize / 400;
		let frame = FRAMES.iter().position(|&units| units * unit == spec.frame).unwrap() as u8;
		let source = SOURCES.iter().position(|&source| source == spec.source).unwrap() as u8;
		for index in 0..48 {
			match index {
				4 => data.extend_from_slice(&[2 | 16 | 32, 15]),
				8 => data.extend_from_slice(&[0, (kbits / 2).max(12)]),
				// Music for speech, and speech for music.
				12 => data.extend_from_slice(&[1, if config.signal == Signal::Music { 1 } else { 2 }]),
				16 => data.push(2 | u8::from(!config.dtx) << 3),
				24 => data.extend_from_slice(&[0, kbits, 2 | 16 | 64, 5]),
				32 => data.extend_from_slice(&[2 | 16, 0]),
				36 => data.push(3),
				_ => {}
			}
			// Frame 20 at a thousandth of the level; interleave signed 16-bit and float encodes.
			let edit = match index {
				20 => 8 << 4,
				// Multiple NaNs, infinities, and both.
				22 | 38 => 6 << 4,
				26 => 4 << 4,
				30 => 5 << 4,
				34 => 7 << 4,
				_ => 0,
			};
			let kind = if index % 4 == 1 || index == 20 { 6 } else { 4 };
			// A sample short, and one over, of each type.
			let room = match index {
				40 | 41 => 0b01_11,
				43 | 45 => 0b10_11,
				_ => 2,
			};
			data.extend_from_slice(&[kind | frame << 3, source | edit, room]);
		}
		seeds.push(("opus_encode", spec.name.to_string(), data));
	}
	seeds
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn empty_packets_and_oversized_losses_keep_decoders_in_sync() {
		for output in [0, 8] {
			let mut data = vec![1, 0];
			for op in [3, 3 | 16] {
				data.extend([op | output, 8, 0, 0]);
			}
			data.extend([2 | output, 49, 3 | output, 0, 3, 0, 0xf8, 0xff, 0xfe]);
			decode(&data);
		}
	}

	/// Every committed regression replays alike.
	#[test]
	fn regressions() {
		let root =
			std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
				.join("fuzz/regressions");
		for (name, target) in TARGETS {
			let dir = root.join(name);
			// Skip only a missing directory, so an unreadable one fails instead of passing empty.
			if !dir.try_exists().expect("could not check the regression directory") {
				continue;
			}
			for entry in std::fs::read_dir(dir).unwrap() {
				let path = entry.unwrap().path();
				target(&std::fs::read(&path).unwrap());
			}
		}
	}

	/// Every seed replays alike.
	#[test]
	fn seeds_replay_alike() {
		for (name, _, data) in seeds() {
			let target = TARGETS.iter().find(|(target, _)| *target == name).unwrap().1;
			target(&data);
		}
	}
}
