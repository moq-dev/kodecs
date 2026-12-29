//! NVDEC against independent decoders: `just nvidia` runs these on an NVIDIA GPU.

use std::{
	num::{NonZeroU32, NonZeroUsize},
	sync::{mpsc, Arc, Mutex},
};

use kodecs_h264_harness::{
	access_units,
	conformance::{self, Archive, Stream},
	kodecs::Kodecs,
	source::Frame,
	Decoder as _,
};
use kodecs_nvenc::{
	cuda::{self, Size},
	decode::{Codec, Config, Decoder, Deinterlace, Error, Picture, Pool},
	encode::{self, Color, Encoder, Force, Framerate, Profile, Qp, QualityLevel, Rate},
};

fn download(buffer: &cuda::Buffer) -> Vec<u8> {
	let mut out = Vec::new();
	buffer.download(&mut out).unwrap();
	out
}

/// Encode one picture from start to finish.
fn encode(encoder: &mut Encoder, input: Arc<cuda::Buffer>) -> Vec<u8> {
	encoder.submit(input, Force::None).unwrap();
	let mut data = Vec::new();
	encoder.receive(&mut data).unwrap().unwrap();
	data
}

/// The conformance streams NVDEC does not decode bit-exact: this one crops the left and top, which the
/// driver's parser reports as uncropped.
const FAILS: &[&str] = &["CVFC1_Sony_C"];

const PATTERN: &[u8] = include_bytes!("../../kodecs-h264/tests/data/bframes_64x64_pattern_30f.h264");
const LARGER: &[u8] = include_bytes!("../../kodecs-h264/tests/data/seq_100x66_pattern_5f.h264");
const INTERLACED: &[u8] = include_bytes!("../../kodecs-h264/tests/data/mbaff_64x64_8f.h264");
const HIGH10: &[u8] = include_bytes!("../../kodecs-h264/tests/data/high10_64x64_6f.h264");

fn open(config: &Config) -> Decoder {
	Decoder::open(&cuda::open(0).expect("an NVIDIA GPU"), config).unwrap()
}

/// Fields woven back together, as every reference decoder leaves them.
fn woven(codec: Codec) -> Config {
	let mut config = Config::new(codec);
	config.deinterlace = Deinterlace::Off;
	config
}

/// Decode `units` to the end of the stream, tagging each with its index.
fn decode<'a>(decoder: &mut Decoder, units: impl IntoIterator<Item = &'a [u8]>) -> Vec<Picture> {
	let mut pictures = Vec::new();
	for (index, unit) in units.into_iter().enumerate() {
		decoder.decode(unit, index as u64).unwrap();
		pictures.extend(std::iter::from_fn(|| decoder.receive()));
	}
	decoder.flush().unwrap();
	pictures.extend(std::iter::from_fn(|| decoder.receive()));
	pictures
}

/// The picture as I420, with its tag and size.
fn i420(picture: &Picture) -> (u64, Size, Vec<u8>) {
	let size = picture.buffer.size();
	let mut out = download(&picture.buffer);
	let uv = out.split_off((size.width * size.height) as usize);
	out.extend(uv.iter().step_by(2));
	out.extend(uv.iter().skip(1).step_by(2));
	(picture.timestamp, size, out)
}

/// What kodecs-h264's own decoder makes of an H.264 stream.
fn software(stream: &[u8]) -> Vec<(u64, Size, Vec<u8>)> {
	let mut decoder = Kodecs::new();
	let mut pictures = Vec::new();
	let mut receive = |decoder: &mut Kodecs| {
		while let Some(picture) = decoder.receive().unwrap() {
			let size = Size::new(picture.width as u32, picture.height as u32);
			pictures.push((picture.id, size, Frame::copy(&picture).data));
		}
	};
	for (index, unit) in access_units(stream, true).unwrap().iter(stream).enumerate() {
		decoder.send(unit, index as u64).unwrap();
		receive(&mut decoder);
	}
	decoder.flush().unwrap();
	receive(&mut decoder);
	pictures
}

fn assert_same(decoded: &[Picture], expected: &[(u64, Size, Vec<u8>)]) {
	let tags = |pictures: &mut dyn Iterator<Item = (u64, Size)>| pictures.collect::<Vec<_>>();
	assert_eq!(
		tags(&mut decoded.iter().map(|picture| (picture.timestamp, picture.buffer.size()))),
		tags(&mut expected.iter().map(|(tag, size, _)| (*tag, *size)))
	);
	for (index, (picture, expected)) in decoded.iter().zip(expected).enumerate() {
		assert!(i420(picture) == *expected, "picture {index} differs");
	}
}

/// NVDEC behind the harness, which checks each picture's samples, size, and tag.
struct Nvdec {
	decoder: Decoder,
	picture: Vec<u8>,
}

impl kodecs_h264_harness::Decoder for Nvdec {
	fn send(&mut self, au: &[u8], id: u64) -> kodecs_h264_harness::Result<()> {
		self.decoder.decode(au, id).map_err(failed)
	}

	fn flush(&mut self) -> kodecs_h264_harness::Result<()> {
		self.decoder.flush().map_err(failed)
	}

	fn receive(&mut self) -> kodecs_h264_harness::Result<Option<kodecs_h264_harness::Picture<'_>>> {
		let Some(picture) = self.decoder.receive() else {
			return Ok(None);
		};
		let (id, size, picture) = i420(&picture);
		self.picture = picture;
		let (width, height) = (size.width as usize, size.height as usize);
		let (y, chroma) = self.picture.split_at(width * height);
		let (u, v) = chroma.split_at(chroma.len() / 2);
		let plane = |data, stride| kodecs_h264_harness::Plane { data, stride };
		Ok(Some(kodecs_h264_harness::Picture {
			id,
			width,
			height,
			planes: [plane(y, width), plane(u, width / 2), plane(v, width / 2)],
		}))
	}
}

fn failed(error: Error) -> kodecs_h264_harness::Error {
	kodecs_h264_harness::Error::Decoder(error.into())
}

/// Every ITU stream in kodecs-h264's scope but [`FAILS`] decodes bit for bit, in order, with each
/// access unit's own tag, and [`FAILS`] stays exact.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC and its driver, and `just fetch`"]
fn itu_streams_are_bit_exact() {
	let check = |stream: Stream| {
		let mut nvdec = Nvdec {
			decoder: open(&woven(Codec::H264)),
			picture: Vec::new(),
		};
		let result = Archive::open(stream).and_then(|archive| archive.check(&mut nvdec));
		match (result, FAILS.contains(&stream.name)) {
			(Ok(_), false) | (Err(kodecs_h264_harness::Error::Mismatch { .. }), true) => None,
			(result, _) => Some(format!("{}: {result:?}", stream.name)),
		}
	};
	// Unpacking and comparing take longer than the GPU, so work on a few streams at once.
	let streams = Mutex::new(conformance::streams().into_iter());
	let next = || streams.lock().unwrap().next();
	let unexpected: Vec<String> = std::thread::scope(|scope| {
		let workers: Vec<_> = (0..4)
			.map(|_| scope.spawn(|| std::iter::from_fn(next).filter_map(check).collect::<Vec<_>>()))
			.collect();
		workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
	});
	assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
}

/// FFmpeg's `framecrc` of a packed NV12 picture: Adler-32 from zero.
fn adler32(nv12: &[u8]) -> u32 {
	let (a, b) = nv12.iter().fold((0, 0), |(a, b), byte| {
		let a = (a + u32::from(*byte)) % 65521;
		(a, (b + a) % 65521)
	});
	b << 16 | a
}

/// Check a 198x162 stream, which codes a larger size, against `ffmpeg -pix_fmt nv12 -f framecrc`,
/// whose decoders are software. `tags` are the access units in output order, as ffprobe's `pkt_pos`
/// gives them.
fn check_crcs(codec: Codec, units: &[&[u8]], tags: [u64; 12], crcs: [u32; 12]) {
	// A second stream in the same decoder must match too.
	let mut decoder = open(&Config::new(codec));
	for _ in 0..2 {
		let decoded: Vec<_> = decode(&mut decoder, units.iter().copied())
			.iter()
			.map(|picture| {
				assert_eq!(picture.buffer.size(), Size::new(198, 162));
				(picture.timestamp, adler32(&download(&picture.buffer)))
			})
			.collect();
		assert_eq!(decoded, tags.into_iter().zip(crcs).collect::<Vec<_>>());
	}
}

/// `x265 aud=1:repeat-headers=1:bframes=3:b-pyramid=1:keyint=8:crf=30`, so pictures reorder.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC and its driver"]
fn h265_is_bit_exact() {
	let stream = include_bytes!("data/main_198x162_bframes_12f.h265");
	// Each access unit starts with a delimiter.
	let mut starts: Vec<usize> = (0..stream.len())
		.filter(|at| stream[*at..].starts_with(&[0, 0, 0, 1, 0x46, 1]))
		.collect();
	starts.push(stream.len());
	let units: Vec<&[u8]> = starts.windows(2).map(|unit| &stream[unit[0]..unit[1]]).collect();
	check_crcs(
		Codec::H265,
		&units,
		[0, 3, 2, 1, 6, 5, 7, 4, 8, 11, 10, 9],
		[
			0xf61a_c142,
			0xeb93_c62b,
			0x9eb4_bace,
			0x277f_cb06,
			0xabbc_e47b,
			0x141c_f59a,
			0xf126_0bed,
			0xd614_f061,
			0x6969_129d,
			0x9cac_33a5,
			0x8383_3971,
			0x7d6e_2420,
		],
	);
}

/// The temporal units of an IVF file: a 32-byte header, then each after 12 bytes with its size.
fn ivf(mut file: &'static [u8]) -> Vec<&'static [u8]> {
	file = &file[32..];
	let mut units = Vec::new();
	while !file.is_empty() {
		let size = u32::from_le_bytes(file[..4].try_into().unwrap()) as usize;
		units.push(&file[12..][..size]);
		file = &file[12 + size..];
	}
	units
}

/// `SVT-AV1 crf=40:pred-struct=2`, whose temporal units hold hidden pictures that later ones show,
/// without and with film grain.
#[test]
#[ignore = "requires an NVIDIA GPU with AV1 NVDEC and its driver"]
fn av1_is_bit_exact() {
	let tags = std::array::from_fn(|index| index as u64);
	check_crcs(
		Codec::Av1,
		&ivf(include_bytes!("data/main_198x162_hidden_12f.ivf")),
		tags,
		[
			0xf38c_c127,
			0x56ae_c8b2,
			0x5042_c3df,
			0x755a_d25d,
			0xc3f2_dc32,
			0x914a_f960,
			0x5c3d_07de,
			0x980b_07a2,
			0xdd49_0a05,
			0x6bca_1c50,
			0xcdf4_23ae,
			0xc815_3b5a,
		],
	);
	check_crcs(
		Codec::Av1,
		&ivf(include_bytes!("data/main_198x162_grain_12f.ivf")),
		tags,
		[
			0x9ffa_c466,
			0x6fd5_cb22,
			0x64c8_c438,
			0xef30_d629,
			0x5ba2_dcb4,
			0x625e_f721,
			0x141a_05d9,
			0x5f3d_06c1,
			0xfa62_0b4d,
			0x91e5_1e2b,
			0xef65_2794,
			0x2b63_3cc2,
		],
	);
}

/// A stream that grows and shrinks keeps every picture, including those held across each change.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC and its driver"]
fn a_size_change_keeps_every_picture() {
	let stream = [PATTERN, LARGER, PATTERN, LARGER].concat();
	let units = access_units(&stream, true).unwrap();
	let pictures = decode(&mut open(&woven(Codec::H264)), units.iter(&stream));
	assert_same(&pictures, &software(&stream));
}

/// Streams that share one pooled decoder decode as they would alone.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC and its driver"]
fn a_pooled_decoder_is_bit_exact() {
	let pool = Pool::new(NonZeroUsize::MIN, Size::new(1920, 1088));
	let mut config = Config::new(Codec::H264);
	config.pool = Some(pool.clone());
	assert!(pool.prewarm(&cuda::open(0).unwrap(), &config).unwrap());
	for stream in [PATTERN, LARGER, PATTERN] {
		let mut decoder = open(&config);
		let pictures = decode(&mut decoder, access_units(stream, true).unwrap().iter(stream));
		assert_eq!(pool.idle(), 0, "the stream did not take the pooled decoder");
		assert_same(&pictures, &software(stream));
		drop(decoder);
		assert_eq!(pool.idle(), 1);
	}
}

/// Interlaced pictures are deinterlaced unless told otherwise, one for each pair of fields. The
/// expected woven ones are FFmpeg's.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC and its driver"]
fn deinterlacing_changes_only_the_samples() {
	let woven = [
		(0, 0x3b65_563e),
		(2, 0x5792_5b41),
		(3, 0xe13f_5c76),
		(1, 0x266e_5694),
		(4, 0x44ac_53e9),
		(5, 0xbcb3_4e40),
		(7, 0x5906_4f49),
		(6, 0xef8b_4d0d),
	];
	for (deinterlace, same) in [
		(Deinterlace::Off, true),
		(Deinterlace::Auto, false),
		(Deinterlace::Always, false),
	] {
		let mut config = Config::new(Codec::H264);
		config.deinterlace = deinterlace;
		let units = access_units(INTERLACED, true).unwrap();
		let decoded: Vec<_> = decode(&mut open(&config), units.iter(INTERLACED))
			.iter()
			.map(|picture| (picture.timestamp, adler32(&download(&picture.buffer))))
			.collect();
		assert!(decoded.iter().map(|(tag, _)| tag).eq(woven.iter().map(|(tag, _)| tag)));
		assert_eq!(decoded == woven, same, "{deinterlace:?}");
	}
}

/// What cannot decode is refused by name, when the decoder opens or at the stream's first picture.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC and its driver"]
fn unsupported_streams_are_refused() {
	let units = access_units(HIGH10, true).unwrap();
	let mut decoder = open(&Config::new(Codec::H264));
	for unit in units.iter(HIGH10).take(2) {
		match decoder.decode(unit, 0) {
			Err(Error::Unsupported(reason)) => assert!(reason.contains("10-bit"), "{reason}"),
			other => panic!("{other:?}"),
		}
	}
	// The same decoder still takes a stream it can decode.
	let pictures = decode(&mut decoder, access_units(PATTERN, true).unwrap().iter(PATTERN));
	assert_same(&pictures, &software(PATTERN));

	let mut config = Config::new(Codec::H264);
	config.size = Some(Size::new(16384, 16384));
	let refused = Decoder::open(&cuda::open(0).unwrap(), &config);
	assert!(matches!(refused, Err(Error::Unsupported(_))), "{refused:?}");
}

/// Decoded pictures, scaled as they decode, encode in place and come back nearly the same.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC, NVENC, and its driver"]
fn decoded_pictures_encode_without_a_copy() {
	let size = Size::new(320, 256);
	let mut config = Config::new(Codec::H264);
	config.scale = Some(size);
	let units = access_units(PATTERN, true).unwrap();
	let pictures = decode(&mut open(&config), units.iter(PATTERN));
	assert_eq!(pictures.len(), 30);
	let scaled: Vec<_> = pictures.iter().map(i420).collect();

	let rate = Rate::Constant {
		bitrate: NonZeroU32::new(100_000_000).unwrap(),
		buffer: NonZeroU32::new(100_000_000).unwrap(),
	};
	let codec = encode::Codec::H264(Profile::High);
	let mut config = encode::Config::new(
		codec,
		size,
		Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
		rate,
		Color::BT601,
	);
	config.qp = Qp::new(Some(10), Some(10)).unwrap();
	let mut encoder = Encoder::open(&cuda::open(0).unwrap(), &config).unwrap();
	let mut stream = Vec::new();
	for picture in pictures {
		stream.extend(encode(&mut encoder, Arc::new(picture.buffer)));
	}
	let encoded = software(&stream);
	assert_eq!(encoded.len(), scaled.len());
	for (index, ((_, encoded_size, encoded), (_, _, scaled))) in encoded.iter().zip(&scaled).enumerate() {
		assert_eq!(*encoded_size, size);
		// H.264's quantizer step at QP 10 is 2, so no sample should move far from its own picture's,
		// while a wrong plane, pitch, or picture would.
		let error: u64 = encoded.iter().zip(scaled).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
		assert!(
			error / (encoded.len() as u64) < 2,
			"picture {index} is off by {error} in all"
		);
	}
}

/// Threads each decode what they encode, their encoder still open, as a transcoder's do (#493).
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC, NVENC, and its driver"]
fn threads_decode_beside_open_encoders() {
	let size = Size::new(320, 240);
	let rate = Rate::Constant {
		bitrate: NonZeroU32::new(1_000_000).unwrap(),
		buffer: NonZeroU32::new(100_000).unwrap(),
	};
	std::thread::scope(|scope| {
		for thread in 0..8 {
			scope.spawn(move || {
				let cuda = cuda::open(0).unwrap();
				let mut input = cuda::Buffer::new(&cuda, size).unwrap();
				input.upload(&vec![128; 320 * 240 * 3 / 2]).unwrap();
				let input = Arc::new(input);
				for round in 0..15 {
					let (encoded, decoded) = match (thread + round) % 2 {
						0 => (encode::Codec::H265, Codec::H265),
						_ => (encode::Codec::H264(Profile::High), Codec::H264),
					};
					let config = encode::Config::new(
						encoded,
						size,
						Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
						rate,
						Color::BT601,
					);
					let mut encoder = Encoder::open(&cuda, &config).unwrap();
					let units: Vec<_> = (0..5).map(|_| encode(&mut encoder, input.clone())).collect();
					let pictures = decode(&mut open(&Config::new(decoded)), units.iter().map(Vec::as_slice));
					assert_eq!(pictures.len(), 5);
					for picture in &pictures {
						assert_eq!(i420(picture).1, size);
					}
				}
			});
		}
	});
}

/// Pictures go from a decoder to an encoder on another thread while the GPU may still be copying them
/// out, and encode to the same bytes as once they are known to be there. The decoder reuses their
/// memory, so an encode that did not wait would read an earlier picture.
#[test]
#[ignore = "requires an NVIDIA GPU with NVDEC, NVENC, and its driver"]
fn pictures_encode_on_another_thread_while_still_copying() {
	// Large, so that the copies take a while.
	let size = Size::new(3840, 2160);
	let three = NonZeroUsize::new(3).unwrap();
	let mut decode_config = Config::new(Codec::H264);
	(decode_config.scale, decode_config.queue_depth) = (Some(size), three);
	let rate = Rate::Quality {
		level: QualityLevel::new(15).unwrap(),
		bitrate: NonZeroU32::new(100_000_000).unwrap(),
		buffer: NonZeroU32::new(100_000_000).unwrap(),
	};
	let codec = encode::Codec::H264(Profile::High);
	let mut encode_config = encode::Config::new(
		codec,
		size,
		Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
		rate,
		Color::BT709,
	);
	encode_config.queue_depth = three;
	let units = access_units(PATTERN, true).unwrap();

	let transcode = |wait: bool| -> Vec<Vec<u8>> {
		let (sender, receiver) = mpsc::sync_channel::<cuda::Buffer>(1);
		std::thread::scope(|scope| {
			let encoded = scope.spawn(|| {
				let mut encoder = Encoder::open(&cuda::open(0).unwrap(), &encode_config).unwrap();
				let mut encoded = Vec::new();
				let mut take = |encoder: &mut Encoder| {
					let mut data = Vec::new();
					let taken = encoder.receive(&mut data).unwrap();
					encoded.extend(taken.map(|_| data));
				};
				for buffer in receiver {
					if wait {
						buffer.address().unwrap();
					}
					encoder.submit(Arc::new(buffer), Force::None).unwrap();
					if encoder.is_full() {
						take(&mut encoder);
					}
				}
				(0..3).for_each(|_| take(&mut encoder));
				encoded
			});
			let mut decoder = open(&decode_config);
			let send = |decoder: &mut Decoder| {
				while let Some(picture) = decoder.receive() {
					sender.send(picture.buffer).unwrap();
				}
			};
			for unit in units.iter(PATTERN) {
				decoder.decode(unit, 0).unwrap();
				send(&mut decoder);
			}
			decoder.flush().unwrap();
			send(&mut decoder);
			drop(sender);
			encoded.join().unwrap()
		})
	};
	// The encoder is deterministic, so equal bytes are equal pixels.
	let expected = transcode(true);
	assert_eq!(expected.len(), 30);
	for _ in 0..4 {
		assert!(
			transcode(false) == expected,
			"a picture was encoded before it was copied"
		);
	}
}
