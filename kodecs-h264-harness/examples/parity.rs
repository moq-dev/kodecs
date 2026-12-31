//! Run kodecs-h264 on native Rust and bare WebAssembly, and check that each gives the same answers.
//!
//! The entropy coders, kernels, and syntax replay the scripts Rattle's interpreter answered. The
//! decoder's digests are of whole fixtures, and the encoder's of the streams it codes, which must
//! also decode to its reconstruction. The conformance tests are what ties the native decoder to
//! H.264.1's reference output.
#![forbid(unsafe_code)]

use kodecs_h264::encode::{Config, Profile, Rate};
use kodecs_h264::internals::{self, Set};
use kodecs_h264::{Decoder, Encoder, Picture, PlaneRef, Yuv420};

macro_rules! fixtures {
	($($name:literal: $digest:literal,)*) => {
		[$(($name, include_bytes!(concat!("../../kodecs-h264/tests/data/", $name, ".h264")).as_slice(), $digest)),*]
	};
}

/// Streams in the decoder's scope, and the digest of every picture each holds: CAVLC and CABAC, I, P,
/// and B slices, both transform sizes, cropping, and reordering.
const DECODED: [(&str, &[u8], u64); 8] = fixtures! {
	"bframes_64x64_pattern_30f": 7_577_261_572_783_497_298,
	"closed_gop_64x64_40f": 4_111_933_205_536_120_531,
	"idr_64x64_blue_2f": 3_764_328_410_665_181_152,
	"main_64x64_yellow_5f": 7_069_720_109_676_144_168,
	"main_poc0_64x64_pattern_5f": 3_856_322_354_845_739_907,
	"open_gop_64x64_40f": 7_020_003_224_571_530_112,
	"seq_100x66_pattern_5f": 2_314_635_480_402_253_765,
	"seq_64x64_pattern_5f": 2_992_230_173_934_766_593,
};

/// The digest of the stream each profile codes [`frame`]s to.
const ENCODED: [(Profile, u64); 3] = [
	(Profile::ConstrainedBaseline, 18_068_960_535_787_550_946),
	(Profile::Main, 16_961_326_092_299_965_933),
	(Profile::High, 8_192_637_711_183_618_151),
];

/// The coded size: not whole macroblocks, so it crops.
const WIDTH: usize = 82;
const HEIGHT: usize = 50;

/// FNV-1a.
struct Digest(u64);

impl Digest {
	fn new() -> Self {
		Self(0xcbf2_9ce4_8422_2325)
	}

	fn add(&mut self, bytes: &[u8]) {
		for &byte in bytes {
			self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
		}
	}

	fn picture(&mut self, picture: &Picture) {
		self.add(&picture.tag().to_le_bytes());
		let Yuv420 { y, cb, cr } = picture.planes();
		for plane in [y, cb, cr] {
			for row in plane.data.chunks(plane.stride) {
				self.add(&row[..plane.width]);
			}
		}
	}
}

fn replay() {
	for line in include_str!("../../kodecs-h264/mir/cases.txt").lines() {
		// An empty script leaves its field empty.
		let mut fields = line.split(' ');
		let name = fields.next().expect("case name");
		let hex = fields.next().expect("case script");
		let want: u64 = fields.next().expect("case answer").parse().expect("case number");
		let script: Vec<u8> = (0..hex.len())
			.step_by(2)
			.map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("case hex"))
			.collect();
		assert_eq!(internals::replay_mir_case(name, &script), Some(want), "{line}");
	}
}

/// Digest every picture of an Annex B stream, tagged with its NAL unit's index.
fn decode(mut decoder: Decoder, mut stream: &[u8]) -> u64 {
	let mut digest = Digest::new();
	let max_bytes = stream.len();
	let mut tag = 0;
	while let Some(nal) = kodecs_h264::split_annex_b(&mut stream, max_bytes).unwrap() {
		decoder.unit(tag).finish_with(nal).unwrap();
		tag += 1;
		while let Some(picture) = decoder.next_picture() {
			digest.picture(picture);
		}
	}
	assert_eq!(decoder.flush(), None);
	while let Some(picture) = decoder.next_picture() {
		digest.picture(picture);
	}
	digest.0
}

/// A textured frame that pans, with a noisy block that no motion vector predicts.
fn frame(index: usize) -> [Vec<u8>; 3] {
	let mut seed = 0x9e37_79b9_u32 ^ index as u32;
	let mut plane = |width: usize, height: usize| {
		(0..width * height)
			.map(|at| {
				let (x, y) = (at % width + 3 * index, at / width + index);
				seed ^= seed << 13;
				seed ^= seed >> 17;
				seed ^= seed << 5;
				let texture = ((x * 5) ^ (y * 3)) % 96 + x / 2 + 40;
				let noise = if at / width < 12 && at % width < 20 {
					seed as usize % 64
				} else {
					0
				};
				(texture + noise).min(255) as u8
			})
			.collect()
	};
	[
		plane(WIDTH, HEIGHT),
		plane(WIDTH / 2, HEIGHT / 2),
		plane(WIDTH / 2, HEIGHT / 2),
	]
}

/// Digest the stream `profile` codes, checking that it decodes to the encoder's reconstruction.
fn encode(profile: Profile) -> u64 {
	let mut config = Config::new(WIDTH as u32, HEIGHT as u32, (30, 1));
	config.profile = profile;
	config.rate = Rate::Quantizer(24);
	let mut encoder = Encoder::new(config).unwrap();
	let mut decoder = Decoder::new();
	let mut digest = Digest::new();
	let mut pictures = 0;
	for index in 0..6 {
		let planes = frame(index);
		let [y, cb, cr] = [0, 1, 2].map(|at| {
			let shift = usize::from(at > 0);
			PlaneRef {
				data: &planes[at],
				stride: WIDTH >> shift,
				width: WIDTH >> shift,
				height: HEIGHT >> shift,
			}
		});
		let mut out = Vec::new();
		// The second IDR picture codes intra after inter pictures.
		encoder.encode(Yuv420 { y, cb, cr }, index == 4, &mut out).unwrap();
		digest.add(&out);

		let unit = decoder.decode_access_unit(&out, index as u64).unwrap();
		assert!(unit.lost.is_none() && unit.abandoned.is_none(), "{unit:?}");
		while let Some(picture) = decoder.next_picture() {
			let samples = |picture: &Picture| {
				let Yuv420 { y, cb, cr } = picture.planes();
				[y, cb, cr].map(|plane| {
					let rows = plane.data.chunks(plane.stride);
					rows.flat_map(|row| &row[..plane.width]).copied().collect::<Vec<u8>>()
				})
			};
			assert!(
				samples(picture) == samples(encoder.reconstruction()),
				"{profile:?} picture {index} differs from the reconstruction"
			);
			pictures += 1;
		}
	}
	assert_eq!((decoder.flush(), pictures), (None, 6));
	digest.0
}

fn check() {
	replay();
	for set in [Set::Scalar, Set::Simd] {
		let actual = DECODED.map(|(name, stream, _)| (name, decode(internals::decoder(set), stream)));
		assert_eq!(actual, DECODED.map(|(name, _, digest)| (name, digest)), "{set:?}");
	}
	assert_eq!(ENCODED.map(|(profile, _)| (profile, encode(profile))), ENCODED);
}

fn main() {
	check();
}

#[test]
fn parity() {
	check();
}
