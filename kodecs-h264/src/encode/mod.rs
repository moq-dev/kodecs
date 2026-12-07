//! The encoder: Constrained Baseline at a fixed QP, CAVLC, an IDR picture then P pictures, each
//! macroblock's prediction chosen by SATD: `P_Skip`, one motion vector found by a fast search
//! ([`inter`]), or 16x16 or 4x4 intra prediction.

mod cavlc;
mod inter;
mod macroblock;
mod transform;

use crate::PlaneRef;
use crate::decode::deblock;
use crate::decode::macroblock::{Context, Kind};
use crate::decode::mc::Kernels;
use crate::decode::picture::{Format, Picture};
use crate::decode::state::{Mbs, SliceParams};
use crate::syntax::write::{BitWriter, nal, slice_bits};
use crate::syntax::{
	Error, Level, Limits, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile, Restriction, SliceHeaderBuilder,
	SliceType, Sps, SpsBuilder, Timing, Vui,
};

use inter::Reference;
use macroblock::{Coder, Source};

/// The most bits a macroblock's `macroblock_layer()` may take in 8-bit 4:2:0, `128 + RawMbBits`
/// (A.3.1); one that would take more is coded as `I_PCM`, which takes fewer.
const MAX_MB_BITS: usize = 128 + 3072;

/// `frame_num`'s bits, `log2_max_frame_num_minus4 + 4`.
const LOG2_MAX_FRAME_NUM: u8 = 4;

/// How an [`Encoder`] codes its frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
	/// Luma width in pixels, even.
	pub width: u32,
	/// Luma height in pixels, even.
	pub height: u32,
	/// Frames per second, as a numerator and denominator, which the stream's timing and level
	/// carry.
	pub fps: (u32, u32),
	/// The QP of every macroblock, up to 51: lower is better quality and more bits. A fixed QP
	/// bounds no bitrate or picture size, so the stream's level holds its frame size and rate
	/// but not `MaxBR` or `MinCR`.
	pub qp: u8,
	/// The last pictures each P picture may predict from, up to 2, or 0 to code every picture
	/// intra.
	pub refs: u8,
}

impl Config {
	/// Frames of `width` by `height` at `fps`, at QP 26, P pictures predicting from the last.
	pub fn new(width: u32, height: u32, fps: (u32, u32)) -> Self {
		Self {
			width,
			height,
			fps,
			qp: 26,
			refs: 1,
		}
	}
}

/// An H.264 encoder writing Constrained Baseline streams at a fixed QP: CAVLC, the deblocking
/// filter on, and each macroblock's prediction chosen by SATD, with no rate-distortion
/// optimization.
///
/// Feed it 8-bit 4:2:0 frames with [`encode`](Self::encode), which appends each frame's access
/// unit: the first an IDR picture after the SPS and PPS, the rest P pictures predicting from the
/// last [`Config::refs`] pictures, or I pictures where that is 0, each output as soon as it is
/// decoded. [`reconstruction`](Self::reconstruction) is the picture a decoder outputs for the
/// last.
///
/// A P picture's macroblocks are `P_Skip` where predicting from the nearest picture with the
/// vector its neighbours imply leaves nothing worth coding, otherwise one 16x16 partition whose
/// vector a fast search finds, to a quarter sample, or intra where that costs less.
pub struct Encoder {
	config: Config,
	sps: Sps,
	pps: Pps,
	format: Format,
	lambda: u32,
	mv_range: [(i32, i32); 2],
	kernels: Kernels,
	src: Source,
	/// The picture being coded.
	pic: Picture,
	/// The pictures P pictures predict from, most recent first.
	refs: Vec<Reference>,
	mbs: Mbs,
	frames: u64,
	/// The macroblock being written, until it is known to fit.
	mb: BitWriter,
}

impl Encoder {
	/// An encoder for `config`, failing with `Range` on a QP over 51, more than 2 references,
	/// an odd or zero size, or a zero frame rate, and with `Level` on a size, rate, or
	/// reference count past every level.
	pub fn new(config: Config) -> Result<Self, Error> {
		let (num, den) = config.fps;
		if config.qp > 51 || config.refs > 2 || num == 0 || den == 0 || config.width == 0 || config.height == 0 {
			return Err(Error::Range);
		}
		// Intra pictures still mark themselves as references, as one slot holds.
		let refs = config.refs.max(1);
		let level = level(config.width.div_ceil(16), config.height.div_ceil(16), config.fps)?;
		let sps = SpsBuilder::new(Profile::Baseline, level)
			// constraint_set0_flag and constraint_set1_flag: Constrained Baseline.
			.constraint_flags(0xc0)
			.resolution(config.width, config.height)
			.log2_max_frame_num(LOG2_MAX_FRAME_NUM)
			.max_num_ref_frames(refs)
			.pic_order_cnt(PicOrderCnt::Decode)
			.vui(Vui {
				aspect_ratio: None,
				overscan_appropriate: None,
				video_signal: None,
				chroma_loc: None,
				timing: Some(Timing {
					num_units_in_tick: den,
					time_scale: num.checked_mul(2).ok_or(Error::Range)?,
					fixed_frame_rate: true,
				}),
				nal_hrd: None,
				vcl_hrd: None,
				low_delay_hrd: false,
				pic_struct_present: false,
				// Nothing reordered or held: a decoder outputs each picture as it decodes it.
				restriction: Some(Restriction {
					motion_vectors_over_pic_boundaries: true,
					max_bytes_per_pic_denom: 0,
					max_bits_per_mb_denom: 0,
					log2_max_mv_length_horizontal: 16,
					log2_max_mv_length_vertical: 16,
					max_num_reorder_frames: 0,
					max_dec_frame_buffering: refs,
				}),
			})
			.build()?;
		let pps = PpsBuilder::new(&sps)
			.pic_init_qp(config.qp.into())
			.num_ref_idx_l0_default_active(refs)
			.build()?;
		let format = Format::new(&sps)?;
		let qp = f64::from(config.qp);
		Ok(Self {
			config,
			lambda: ((qp - 12.0) / 6.0).exp2().round().max(1.0) as u32,
			mv_range: mv_range(level),
			kernels: Kernels::detect(),
			pic: Picture::new(&format, 0),
			refs: Vec::new(),
			format,
			sps,
			pps,
			src: Source::default(),
			mbs: Mbs::default(),
			frames: 0,
			mb: BitWriter::default(),
		})
	}

	/// The configuration the encoder was made with.
	pub fn config(&self) -> &Config {
		&self.config
	}

	/// Encodes `frame`'s Y, Cb, and Cr planes, appending its access unit, as Annex B NAL units,
	/// to `out`. Fails with `Range` when the planes are not the configured size.
	pub fn encode(&mut self, frame: [PlaneRef<'_>; 3], out: &mut Vec<u8>) -> Result<(), Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		self.load(&frame, width_mbs, height_mbs)?;
		let idr = self.frames == 0;
		let refs = &self.refs[..];
		let header = NaluHeader {
			ref_idc: 3,
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let kind = if refs.is_empty() { SliceType::I } else { SliceType::P };
		let mut slice = SliceHeaderBuilder::new(&self.sps, &self.pps, kind)
			.frame_num((self.frames % (1 << LOG2_MAX_FRAME_NUM)) as u32);
		if idr {
			slice = slice.idr_pic_id(0);
		}
		if !refs.is_empty() {
			// The second picture has only the first to predict from.
			slice = slice.num_ref_idx_l0_active(refs.len() as u8);
		}
		let slice = slice.build(header)?;
		let mut w = slice_bits(&slice, header, &self.sps, &self.pps)?;

		let total = width_mbs * height_mbs;
		self.mbs.reset(width_mbs, height_mbs);
		self.pic.tag = self.frames;
		self.pic.motion.reset(total);
		let params = [SliceParams {
			disable: 0,
			alpha_offset: 0,
			beta_offset: 0,
			chroma_qp_offset: [self.pps.chroma_qp_index_offset, self.pps.second_chroma_qp_index_offset],
		}];
		let mut coder = Coder {
			src: &self.src,
			pic: &mut self.pic,
			mbs: &mut self.mbs,
			qp: self.config.qp.into(),
			lambda: self.lambda,
			refs,
			kernels: &self.kernels,
			mv_range: self.mv_range,
		};
		// P_Skip macroblocks since the last coded one, which mb_skip_run counts.
		let mut skipped = 0;
		for addr in 0..total {
			let (x, y) = (addr % width_mbs, addr / width_mbs);
			let (left, top) = coder
				.mbs
				.neighbour_totals((x > 0).then(|| addr - 1), (y > 0).then(|| addr - width_mbs));
			let ctx = Context {
				p: kind == SliceType::P,
				b: false,
				transform_8x8: self.pps.transform_8x8_mode,
				direct_8x8: self.sps.direct_8x8_inference,
				extended_levels: false,
				refs: [refs.len() as u8, 0],
				left,
				top,
			};
			self.mb.clear();
			let coded = if refs.is_empty() {
				coder.code(addr).map(|mb| (mb, None))
			} else {
				coder.code_p(addr)
			};
			let coded = match coded {
				Ok((mb, motion)) if mb.kind == Kind::Skip => {
					skipped += 1;
					coder.store(addr, &mb, motion);
					None
				}
				Ok((mb, motion)) => match cavlc::write(&mut self.mb, &ctx, &mb) {
					Ok(()) if self.mb.len() <= MAX_MB_BITS => Some(Ok((mb, motion))),
					Ok(()) | Err(Error::Range) => Some(Err(())),
					Err(err) => return Err(err),
				},
				Err(Error::Range) => Some(Err(())),
				Err(err) => return Err(err),
			};
			if let Some(coded) = coded {
				if ctx.p {
					w.ue(std::mem::take(&mut skipped))?;
				}
				let (mb, motion) = match coded {
					Ok(coded) => {
						w.append(&self.mb);
						coded
					}
					Err(()) => {
						// Straight into the slice, as its samples align to the slice's bytes.
						let mb = coder.pcm(addr);
						cavlc::write(&mut w, &ctx, &mb)?;
						(mb, None)
					}
				};
				coder.store(addr, &mb, motion);
			}
			// A row is filtered once the row below, which predicts from its unfiltered samples,
			// is reconstructed.
			if x + 1 == width_mbs && y > 0 {
				deblock::row(&mut coder.pic.planes, &coder.pic.motion, coder.mbs, &params, y - 1);
			}
		}
		if skipped > 0 {
			w.ue(skipped)?;
		}
		deblock::row(
			&mut self.pic.planes,
			&self.pic.motion,
			&self.mbs,
			&params,
			height_mbs - 1,
		);

		if idr {
			self.sps.write(3, out)?;
			self.pps.write(3, out)?;
		}
		nal(header, &w.trailing(), out)?;
		self.frames += 1;
		if self.config.refs > 0 {
			// The oldest reference's buffers take the next picture.
			let mut reference = if self.refs.len() == usize::from(self.config.refs) {
				self.refs.pop().expect("a full list holds a reference")
			} else {
				Reference::new(&self.format)
			};
			std::mem::swap(&mut reference.pic, &mut self.pic);
			reference.update(self.frames, &self.kernels);
			self.refs.insert(0, reference);
		}
		Ok(())
	}

	/// Copies `frame` into the source, padded to whole macroblocks.
	fn load(&mut self, frame: &[PlaneRef<'_>; 3], width_mbs: usize, height_mbs: usize) -> Result<(), Error> {
		for (index, plane) in frame.iter().enumerate() {
			let shift = usize::from(index > 0);
			let (width, height) = (
				self.config.width as usize >> shift,
				self.config.height as usize >> shift,
			);
			let span = (height - 1)
				.checked_mul(plane.stride)
				.and_then(|rows| rows.checked_add(width));
			if (plane.width, plane.height) != (width, height)
				|| plane.stride < width
				|| span.is_none_or(|span| plane.data.len() < span)
			{
				return Err(Error::Range);
			}
			let (stride, rows) = ((16 * width_mbs) >> shift, (16 * height_mbs) >> shift);
			let out = &mut self.src.planes[index];
			out.clear();
			for row in 0..rows {
				let src = &plane.data[row.min(height - 1) * plane.stride..][..width];
				out.extend_from_slice(src);
				out.resize(out.len() + stride - width, src[width - 1]);
			}
			self.src.strides[index] = stride;
		}
		Ok(())
	}

	/// The picture a decoder outputs for the last frame [`encode`](Self::encode) coded, deblocked
	/// and cropped, tagged with that frame's index from 0.
	pub fn reconstruction(&self) -> &Picture {
		self.refs.first().map_or(&self.pic, |r| &r.pic)
	}
}

/// The motion vector range of `level` in quarter samples, horizontal then vertical, inclusive
/// (Table A-1's `MaxVmvR`, and A.3.1's horizontal range).
fn mv_range(level: Level) -> [(i32, i32); 2] {
	let quarter = |samples: i32| (-4 * samples, 4 * samples - 1);
	match level {
		Level::L6 | Level::L6_1 | Level::L6_2 => [quarter(8192); 2],
		Level::L1 => [quarter(2048), quarter(64)],
		Level::L1B | Level::L1_1 | Level::L1_2 | Level::L1_3 | Level::L2 => [quarter(2048), quarter(128)],
		Level::L2_1 | Level::L2_2 | Level::L3 => [quarter(2048), quarter(256)],
		_ => [quarter(2048), quarter(512)],
	}
}

/// The lowest level whose frame size, macroblock rate, and NAL unit size (Table A-1), and frame
/// interval (A.3.1's `fR`), hold frames of `width_mbs` by `height_mbs` macroblocks at `fps`,
/// every macroblock at its most bits. Every level's decoded picture buffer holds the two
/// reference frames [`Config::refs`] allows of its largest frame size.
///
/// A fixed QP bounds no bitrate or picture size, so `MaxBR` and each access unit's `MinCR`
/// bound are left to rate control, as x264 leaves them in CQP without a VBV.
fn level(width_mbs: u32, height_mbs: u32, fps: (u32, u32)) -> Result<Level, Error> {
	// Each level with its MaxMBPS and its most frames a second, `1 / fR`.
	const LEVELS: [(Level, u64, u64); 19] = [
		(Level::L1, 1485, 172),
		(Level::L1_1, 3000, 172),
		(Level::L1_2, 6000, 172),
		(Level::L1_3, 11880, 172),
		(Level::L2, 11880, 172),
		(Level::L2_1, 19800, 172),
		(Level::L2_2, 20250, 172),
		(Level::L3, 40500, 172),
		(Level::L3_1, 108000, 172),
		(Level::L3_2, 216000, 172),
		(Level::L4, 245760, 172),
		(Level::L4_1, 245760, 172),
		(Level::L4_2, 522240, 172),
		(Level::L5, 589824, 172),
		(Level::L5_1, 983040, 172),
		(Level::L5_2, 2073600, 172),
		(Level::L6, 4177920, 300),
		(Level::L6_1, 8355840, 300),
		(Level::L6_2, 16711680, 300),
	];
	let (w, h) = (u64::from(width_mbs), u64::from(height_mbs));
	let frame = w * h;
	// Past every level, and bounding the products below.
	if frame > u64::from(crate::syntax::MAX_FS) {
		return Err(Error::Level);
	}
	// The macroblocks a second, rounded up.
	let rate = (frame * u64::from(fps.0)).div_ceil(u64::from(fps.1));
	// Every macroblock at its most, plus emulation prevention's worst case, a byte in three.
	let bytes = frame as usize * MAX_MB_BITS / 8 * 3 / 2 + 1024;
	for (level, max_mbps, max_fps) in LEVELS {
		let limits = Limits::new(Profile::Baseline, false, level)?;
		let max_fs = u64::from(limits.max_fs);
		if frame <= max_fs
			&& w * w <= 8 * max_fs
			&& h * h <= 8 * max_fs
			&& rate <= max_mbps
			&& u64::from(fps.0) <= max_fps * u64::from(fps.1)
			&& bytes <= limits.max_nal_bytes
		{
			return Ok(level);
		}
	}
	Err(Error::Level)
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;
	use crate::Decoder;

	/// A small deterministic generator, so the tests need no dependency.
	pub struct Rng(u64);

	impl Rng {
		pub fn new(seed: u64) -> Self {
			Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
		}

		pub fn next(&mut self) -> u64 {
			self.0 ^= self.0 << 13;
			self.0 ^= self.0 >> 7;
			self.0 ^= self.0 << 17;
			self.0
		}

		pub fn below(&mut self, n: u64) -> u64 {
			self.next() % n
		}
	}

	/// An I420 frame of `width` by `height`.
	#[derive(Clone)]
	struct Frame {
		width: usize,
		height: usize,
		planes: [Vec<u8>; 3],
	}

	impl Frame {
		/// A frame mixing what intra coding meets: gradients, flat areas, edges, and noise, with
		/// `n` moving it.
		fn new(width: usize, height: usize, n: usize, rng: &mut Rng) -> Self {
			let planes = std::array::from_fn(|index| {
				let shift = usize::from(index > 0);
				let (w, h) = (width >> shift, height >> shift);
				let mut plane = vec![0u8; w * h];
				for y in 0..h {
					for x in 0..w {
						let (gx, gy) = (x << shift, y << shift);
						plane[y * w + x] = match ((gx + 3 * n) / 24 + gy / 20) % 4 {
							0 => (gx * 255 / width.max(1)) as u8,
							1 => 40 + 50 * index as u8,
							2 => {
								if (gx / 3 + gy / 5) % 2 == 0 {
									16
								} else {
									235
								}
							}
							_ => rng.below(256) as u8,
						};
					}
				}
				plane
			});
			Self { width, height, planes }
		}

		/// A smooth texture of waves, as a camera sees, panned by (`x`, `y`) luma samples.
		fn panned(width: usize, height: usize, x: f64, y: f64) -> Self {
			let planes = std::array::from_fn(|index| {
				let shift = usize::from(index > 0);
				let (w, h) = (width >> shift, height >> shift);
				let scale = (1 << shift) as f64;
				let phase = index as f64;
				let mut plane = vec![0u8; w * h];
				for row in 0..h {
					for col in 0..w {
						let (u, v) = (col as f64 * scale + x, row as f64 * scale + y);
						let value = 128.0
							+ 60.0 * (u / 7.3 + phase).sin() * (v / 5.1).cos()
							+ 40.0 * ((u + v) / 11.7).sin()
							+ 20.0 * (u / 3.1 - v / 4.3 + phase).cos();
						plane[row * w + col] = value.round().clamp(0.0, 255.0) as u8;
					}
				}
				plane
			});
			Self { width, height, planes }
		}

		fn planes(&self) -> [PlaneRef<'_>; 3] {
			std::array::from_fn(|index| {
				let shift = usize::from(index > 0);
				PlaneRef {
					data: &self.planes[index],
					stride: self.width >> shift,
					width: self.width >> shift,
					height: self.height >> shift,
				}
			})
		}
	}

	/// Each plane's cropped samples, row by row.
	fn samples(planes: [PlaneRef<'_>; 3]) -> Vec<u8> {
		let mut out = Vec::new();
		for plane in planes {
			for row in 0..plane.height {
				out.extend_from_slice(&plane.data[row * plane.stride..][..plane.width]);
			}
		}
		out
	}

	/// PSNR of `got` against `want`, in dB.
	fn psnr(want: &[u8], got: &[u8]) -> f64 {
		let sse: f64 = want
			.iter()
			.zip(got)
			.map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
			.sum();
		10.0 * (255.0f64.powi(2) * want.len() as f64 / sse.max(1e-9)).log10()
	}

	/// What [`check`] saw of a stream.
	struct Checked {
		/// Each access unit's bytes.
		units: Vec<usize>,
		/// The least PSNR of a reconstruction against its source.
		worst: f64,
		/// Each picture's intra macroblocks.
		intra: Vec<usize>,
		/// Each picture's skipped macroblocks.
		skipped: Vec<usize>,
		/// Each picture's macroblocks' list 0 reference indices and vectors, -1 for intra ones.
		motion: Vec<Vec<(i8, [i16; 2])>>,
	}

	/// Encodes `frames` with `config`, decodes the stream with the crate's own decoder, and
	/// checks every picture against the encoder's reconstruction, bit for bit.
	fn check(config: Config, frames: &[Frame]) -> Checked {
		let what = format!(
			"{}x{} at QP {} with {} refs",
			config.width, config.height, config.qp, config.refs
		);
		let mut encoder = Encoder::new(config).unwrap();
		let mut stream = Vec::new();
		let mut want = Vec::new();
		let mut checked = Checked {
			units: Vec::new(),
			worst: f64::INFINITY,
			intra: Vec::new(),
			skipped: Vec::new(),
			motion: Vec::new(),
		};
		for (n, frame) in frames.iter().enumerate() {
			let len = stream.len();
			encoder.encode(frame.planes(), &mut stream).unwrap();
			checked.units.push(stream.len() - len);
			let recon = encoder.reconstruction();
			assert_eq!(
				(recon.width(), recon.height(), recon.tag()),
				(frame.width, frame.height, n as u64)
			);
			want.push(samples(std::array::from_fn(|i| recon.plane(i))));
			checked.worst = checked.worst.min(psnr(&samples(frame.planes()), want.last().unwrap()));
			checked
				.intra
				.push(recon.motion.intra.iter().filter(|&&intra| intra).count());
			checked
				.skipped
				.push(encoder.mbs.skip.iter().filter(|&&skip| skip).count());
			let m = &encoder.reconstruction().motion;
			checked
				.motion
				.push(m.ref_idx.iter().zip(&m.mv).map(|(r, mv)| (r[0][0], mv[0][0])).collect());
		}
		let mut decoder = Decoder::new();
		let mut got = Vec::new();
		let mut rest = &stream[..];
		while let Some(nal) = crate::split_annex_b(&mut rest, stream.len()).unwrap() {
			decoder
				.unit(0)
				.finish_with(nal)
				.unwrap_or_else(|err| panic!("{what}: {err}"));
			while let Some(picture) = decoder.next_picture() {
				got.push(samples(std::array::from_fn(|i| picture.plane(i))));
			}
		}
		// Picture order count type 2 lets the decoder output each picture at its last macroblock,
		// so none waits for the flush.
		assert_eq!(got.len(), frames.len(), "{what}: pictures held back");
		decoder.flush().unwrap();
		assert!(decoder.next_picture().is_none());
		for (n, (want, got)) in want.iter().zip(&got).enumerate() {
			assert!(want == got, "{what}: frame {n} differs from the reconstruction");
		}
		checked
	}

	/// Encodes `frames` frames of `width` by `height` at `qp` from `refs` references, through
	/// [`check`], returning the stream's length and the least PSNR against the source.
	fn round_trip(width: usize, height: usize, qp: u8, refs: u8, frames: usize) -> (usize, f64) {
		let mut config = Config::new(width as u32, height as u32, (30, 1));
		config.qp = qp;
		config.refs = refs;
		let mut rng = Rng::new(width as u64 * 1000 + height as u64 + u64::from(qp));
		let frames: Vec<_> = (0..frames).map(|n| Frame::new(width, height, n, &mut rng)).collect();
		let checked = check(config, &frames);
		(checked.units.iter().sum(), checked.worst)
	}

	/// Every QP and reference count, and a range of sizes, cropped ones included, decode to the
	/// reconstruction, and quality falls as QP rises.
	#[test]
	fn decodes_to_the_reconstruction() {
		for refs in 0..=2 {
			let mut last = f64::INFINITY;
			let mut last_len = usize::MAX;
			for qp in [0, 8, 16, 24, 32, 40, 51] {
				let (len, quality) = round_trip(64, 48, qp, refs, 4);
				assert!(quality <= last + 0.01, "QP {qp}: {quality:.2} dB after {last:.2}");
				assert!(len <= last_len, "QP {qp}: {len} bytes after {last_len}");
				last = quality;
				last_len = len;
				if qp <= 24 {
					assert!(quality > 35.0, "QP {qp}: {quality:.2} dB");
				}
			}
			for (width, height) in [(16, 16), (2, 2), (18, 34), (100, 66), (176, 144)] {
				round_trip(width, height, 28, refs, 3);
			}
		}
	}

	/// A smooth texture panning by a fraction of a sample each frame codes its P pictures in a
	/// fraction of the IDR picture's bits, from one reference or two, including motion that
	/// carries blocks past the picture's edges.
	#[test]
	fn follows_motion() {
		for (dx, dy) in [(1.25, -0.75), (-0.5, 0.25), (6.5, 5.25)] {
			for refs in 1..=2 {
				let mut config = Config::new(96, 64, (30, 1));
				config.refs = refs;
				let frames: Vec<_> = (0..6)
					.map(|n| Frame::panned(96, 64, dx * n as f64, dy * n as f64))
					.collect();
				let checked = check(config, &frames);
				let what = format!("({dx}, {dy}) with {refs} refs");
				let p: usize = checked.units[1..].iter().sum::<usize>() / 5;
				assert!(
					p * 3 < checked.units[0],
					"{what}: {p} bytes a P picture against {}",
					checked.units[0]
				);
				assert!(checked.worst > 38.0, "{what}: {:.2} dB", checked.worst);
				// The search finds the pan, to within a quarter sample, at three in four
				// macroblocks of every picture, a reference back twice as far.
				let truth = [4.0 * dx, 4.0 * dy];
				for (n, motion) in checked.motion.iter().enumerate().skip(1) {
					let found = motion
						.iter()
						.filter(|(r, mv)| (0..2).all(|i| (f64::from(mv[i]) - f64::from(r + 1) * truth[i]).abs() <= 1.0))
						.count();
					assert!(found * 4 >= 3 * motion.len(), "{what}: frame {n}: {motion:?}");
				}
				// Only content panning in at the right or bottom edge needs intra prediction.
				for (n, motion) in checked.motion.iter().enumerate().skip(1) {
					let mut inside = motion
						.iter()
						.enumerate()
						.filter(|(addr, _)| addr % 6 < 5 && addr / 6 < 3);
					assert!(inside.all(|(_, m)| m.0 >= 0), "{what}: frame {n}: {motion:?}");
				}
			}
		}
	}

	/// A still picture's P pictures are all P_Skip, a few bytes each.
	#[test]
	fn skips_what_holds_still() {
		let frame = Frame::panned(80, 48, 0.0, 0.0);
		let checked = check(Config::new(80, 48, (30, 1)), &[&frame; 4].map(Frame::clone));
		assert_eq!(&checked.skipped[1..], [15; 3]);
		assert!(checked.units[1..].iter().all(|&n| n < 16), "{:?}", checked.units);
	}

	/// After a cut to unrelated content, intra prediction codes what no motion predicts.
	#[test]
	fn codes_cuts_intra() {
		let mut rng = Rng::new(7);
		let frames = [
			Frame::panned(64, 64, 0.0, 0.0),
			Frame::new(64, 64, 0, &mut rng),
			Frame::new(64, 64, 1, &mut rng),
		];
		let checked = check(Config::new(64, 64, (30, 1)), &frames);
		assert!(checked.intra[1] > 8, "{:?}", checked.intra);
		assert!(checked.intra[2] < checked.intra[1], "{:?}", checked.intra);
	}

	/// At QP 0, noise needs more bits than a macroblock may take, so `I_PCM` codes it, losslessly.
	#[test]
	fn pcm_codes_what_overflows() {
		let mut config = Config::new(32, 32, (30, 1));
		config.qp = 0;
		let mut encoder = Encoder::new(config).unwrap();
		let mut rng = Rng::new(9);
		let planes: [Vec<u8>; 3] = std::array::from_fn(|i| {
			(0..if i == 0 { 1024 } else { 256 })
				.map(|_| rng.below(256) as u8)
				.collect()
		});
		let frame: [PlaneRef<'_>; 3] = std::array::from_fn(|i| PlaneRef {
			data: &planes[i],
			stride: if i == 0 { 32 } else { 16 },
			width: if i == 0 { 32 } else { 16 },
			height: if i == 0 { 32 } else { 16 },
		});
		let mut out = Vec::new();
		encoder.encode(frame, &mut out).unwrap();
		let recon = encoder.reconstruction();
		assert_eq!(samples(std::array::from_fn(|i| recon.plane(i))), samples(frame));
	}

	#[test]
	fn refuses_bad_configs() {
		let config = |width, height, fps, qp| {
			let mut config = Config::new(width, height, fps);
			config.qp = qp;
			Encoder::new(config).err()
		};
		assert_eq!(config(64, 64, (30, 1), 52), Some(Error::Range));
		assert_eq!(config(64, 64, (0, 1), 26), Some(Error::Range));
		assert_eq!(config(0, 64, (30, 1), 26), Some(Error::Range));
		assert!(config(63, 64, (30, 1), 26).is_some());
		assert_eq!(config(1 << 16, 16, (30, 1), 26), Some(Error::Level));
		assert_eq!(config(u32::MAX - 1, u32::MAX - 1, (30, 1), 26), Some(Error::Level));
		let mut encoder = Encoder::new(Config::new(32, 32, (30, 1))).unwrap();
		let small = Frame::new(16, 16, 0, &mut Rng::new(1));
		assert_eq!(encoder.encode(small.planes(), &mut Vec::new()), Err(Error::Range));
		let frame = Frame::new(32, 32, 0, &mut Rng::new(1));
		let mut wide = frame.planes();
		wide[0].stride = usize::MAX;
		assert_eq!(encoder.encode(wide, &mut Vec::new()), Err(Error::Range));
	}

	/// Levels follow the frame size and rate.
	#[test]
	fn picks_levels() {
		assert_eq!(level(4, 4, (30, 1)), Ok(Level::L1));
		assert_eq!(level(80, 45, (30, 1)), Ok(Level::L3_2));
		assert_eq!(level(80, 45, (60, 1)), Ok(Level::L3_2));
		assert_eq!(level(120, 68, (30, 1)), Ok(Level::L4_1));
		assert_eq!(level(120, 68, (60, 1)), Ok(Level::L4_2));
		// Past 172 frames a second, A.3.1's fR allows only level 6 and up.
		assert_eq!(level(80, 45, (172, 1)), Ok(Level::L5_1));
		assert_eq!(level(80, 45, (240, 1)), Ok(Level::L6));
		assert_eq!(level(80, 45, (301, 1)), Err(Error::Level));
	}
}
