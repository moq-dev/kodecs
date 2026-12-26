//! Constrained Baseline at a fixed QP or a target bitrate, with one reference picture and CAVLC.

pub(crate) mod cavlc;
mod colour;
mod intra;
mod kernels;
mod macroblock;
mod rate;
mod rows;
mod slice;
mod transform;

pub use colour::{ColourDescription, ColourPrimaries, MatrixCoefficients, Signal, TransferCharacteristics};
pub use rate::Rate;

use std::num::{NonZeroU32, NonZeroUsize};
use std::ops::ControlFlow;

use crate::PlaneRef;
use crate::decode::deblock;
use crate::decode::macroblock::Context;
use crate::decode::mc::{self, PAD, Plane};
use crate::decode::picture::{Format, Picture};
use crate::decode::state::{Mbs, SliceParams};
use crate::decode::tables::chroma_qp;
use crate::syntax::write::{BitWriter, nal, slice_bits};
use crate::syntax::{
	Error, Level, Limits, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile, Restriction, SliceHeaderBuilder,
	SliceType, Sps, SpsBuilder, Timing, Vui,
};

use kernels::{Kernels, Quant};
use macroblock::{Coder, Source};
use rate::Control;
use slice::RowBits;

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
	/// How the encoder spends bits.
	pub rate: Rate,
	/// Signal the input samples' range and optional colour description in every SPS.
	/// This labels the samples without converting them. The default, `None`, omits
	/// video signal information.
	///
	/// ```
	/// use kodecs_h264::encode::{Config, Signal};
	/// let mut config = Config::new(640, 360, (30, 1));
	/// config.video_signal = Some(Signal::LIMITED_BT709);
	/// ```
	pub video_signal: Option<Signal>,
	/// The threads each [`Encoder::encode`] call works on, its own among them. Any number codes
	/// the same stream, more of them in less time. The default is 1, which starts none.
	///
	/// More than a picture's rows of macroblocks, or half its columns, find no work and aren't
	/// started, so [`available_parallelism`](std::thread::available_parallelism) is safe to pass.
	pub threads: NonZeroUsize,
}

impl Config {
	/// Frames of `width` by `height` at `fps`, at QP 26.
	pub fn new(width: u32, height: u32, fps: (u32, u32)) -> Self {
		Self {
			width,
			height,
			fps,
			rate: Rate::default(),
			video_signal: None,
			threads: NonZeroUsize::MIN,
		}
	}

	/// The lowest level [`Encoder::new`] selects for this configuration, without allocating an
	/// encoder.
	///
	/// Fails with [`Error::Range`] on a QP over 51, an odd or zero size, a zero frame rate, or a
	/// frame rate numerator whose double overflows `u32`. Returns [`Error::Level`] on a size, frame
	/// rate, or bitrate past every level.
	pub fn level(&self) -> Result<Level, Error> {
		let (num, den) = self.fps;
		if num == 0
			|| den == 0
			|| num.checked_mul(2).is_none()
			|| self.width == 0
			|| self.height == 0
			|| !self.width.is_multiple_of(2)
			|| !self.height.is_multiple_of(2)
		{
			return Err(Error::Range);
		}
		let bitrate = match self.rate {
			Rate::Quantizer(qp) if qp <= 51 => None,
			Rate::Quantizer(_) => return Err(Error::Range),
			Rate::Variable { bitrate } | Rate::Constant { bitrate } => Some(bitrate),
		};
		level(self.width.div_ceil(16), self.height.div_ceil(16), self.fps, bitrate)
	}
}

/// How an [`Encoder`] picks each picture's QP.
enum Spend {
	Fixed(u8),
	Rate(Control),
}

/// An H.264 encoder writing Constrained Baseline streams at a fixed QP or a target bitrate.
///
/// Feed it 8-bit 4:2:0 frames with [`encode`](Self::encode). The first frame and each requested
/// key frame start a new sequence with the SPS, PPS and an IDR picture. Each other frame is a P
/// picture predicted from the previous [`reconstruction`](Self::reconstruction). A decoder can
/// output each picture immediately.
pub struct Encoder {
	config: Config,
	sps: Sps,
	pps: Pps,
	spend: Spend,
	src: Source,
	pic: Picture,
	/// The last successfully coded picture, deblocked and extended for motion compensation.
	reference: Picture,
	kernels: Kernels,
	/// The decoder's interpolation kernels.
	mc: mc::Kernels,
	max_vmv: i32,
	frame_num: u32,
	idr_pic_id: u32,
	mbs: Mbs,
	frames: u64,
	/// What each thread codes a row with.
	workers: Vec<Worker>,
}

/// What a thread codes a row of macroblocks into.
struct Worker {
	/// The row's Y, Cb, and Cr, before the deblocking filter.
	planes: [Plane; 3],
	bits: RowBits,
	/// The macroblock being written, until it is known to fit.
	mb: BitWriter,
}

impl Encoder {
	/// An encoder for `config`, failing with the same [`Error`] as [`Config::level`].
	pub fn new(config: Config) -> Result<Self, Error> {
		let level = config.level()?;
		let (num, den) = config.fps;
		let (width_mbs, height_mbs) = (config.width.div_ceil(16), config.height.div_ceil(16));
		// The level bounds the macroblocks.
		let macroblocks = width_mbs * height_mbs;
		let control = |bitrate, constant| {
			let caps = au_bits(level, config.fps, macroblocks);
			Spend::Rate(Control::new(bitrate, constant, config.fps, macroblocks, caps))
		};
		let spend = match config.rate {
			Rate::Quantizer(qp) => Spend::Fixed(qp),
			Rate::Variable { bitrate } => control(bitrate, false),
			Rate::Constant { bitrate } => control(bitrate, true),
		};
		let sps = SpsBuilder::new(Profile::Baseline, level)
			// constraint_set0_flag and constraint_set1_flag: Constrained Baseline.
			.constraint_flags(0xc0)
			.resolution(config.width, config.height)
			.log2_max_frame_num(LOG2_MAX_FRAME_NUM)
			.pic_order_cnt(PicOrderCnt::Decode)
			.vui(Vui {
				aspect_ratio: None,
				overscan_appropriate: None,
				video_signal: config.video_signal.map(Into::into),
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
					max_dec_frame_buffering: 1,
				}),
			})
			.build()?;
		// Start at the configured QP or the midpoint. Retunes code deltas from this same PPS.
		let init_qp = match spend {
			Spend::Fixed(qp) => qp,
			Spend::Rate(_) => 26,
		};
		let pps = PpsBuilder::new(&sps).pic_init_qp(init_qp.into()).build()?;
		let format = Format::new(&sps)?;
		let width = 16 * width_mbs as usize;
		let threads = rows::most(width_mbs as usize, height_mbs as usize).min(config.threads.get());
		let workers = std::iter::repeat_with(|| Worker {
			planes: [(width, 16), (width / 2, 8), (width / 2, 8)].map(|(width, height)| Plane::new(width, height)),
			bits: RowBits::default(),
			mb: BitWriter::default(),
		})
		.take(threads)
		.collect();
		Ok(Self {
			config,
			spend,
			pic: Picture::new(&format, 0),
			reference: Picture::new(&format, 0),
			kernels: Kernels::detect(),
			mc: mc::Kernels::detect(),
			// MaxVmvR in quarter samples (Table A-1).
			max_vmv: 4 * match level {
				Level::L1 | Level::L1B => 64,
				Level::L1_1 | Level::L1_2 | Level::L1_3 | Level::L2 => 128,
				Level::L2_1 | Level::L2_2 | Level::L3 => 256,
				Level::L6 | Level::L6_1 | Level::L6_2 => 8192,
				_ => 512,
			},
			frame_num: 0,
			idr_pic_id: 0,
			sps,
			pps,
			src: Source::default(),
			mbs: Mbs::default(),
			frames: 0,
			workers,
		})
	}

	/// The active configuration. After [retuning](Self::set_rate), [its minimum level](Config::level)
	/// may be lower than the stream's original SPS level.
	pub fn config(&self) -> &Config {
		&self.config
	}

	/// Applies a new rate to the next picture without changing the parameter sets or requesting an IDR.
	///
	/// A QP above 51 returns [`Error::Range`]. A bitrate above the original SPS level's
	/// `MaxBR` returns [`Error::Level`]. Either error leaves the encoder unchanged.
	pub fn set_rate(&mut self, rate: Rate) -> Result<(), Error> {
		if rate == self.config.rate {
			return Ok(());
		}
		match rate {
			Rate::Quantizer(qp) if qp > 51 => return Err(Error::Range),
			Rate::Quantizer(qp) => self.spend = Spend::Fixed(qp),
			Rate::Variable { bitrate } | Rate::Constant { bitrate } => {
				let (_, _, _, max_br, _) = limits(self.sps.level);
				if u64::from(bitrate.get()) > 1000 * max_br {
					return Err(Error::Level);
				}
				let constant = matches!(rate, Rate::Constant { .. });
				match &mut self.spend {
					Spend::Rate(control) => control.set(bitrate, constant),
					Spend::Fixed(_) => {
						let mbs = self.sps.width_mbs * self.sps.height_mbs;
						let caps = au_bits(self.sps.level, self.config.fps, mbs);
						self.spend = Spend::Rate(Control::new(bitrate, constant, self.config.fps, mbs, caps));
					}
				}
			}
		}
		self.config.rate = rate;
		Ok(())
	}

	/// Encodes `frame`'s Y, Cb, and Cr planes, appending its access unit, as Annex B NAL units,
	/// to `out`. Clear `out` before each frame when it is used as a per-frame buffer.
	/// [`set_rate`](Self::set_rate) remains capped by the initial SPS level's `MaxBR`.
	/// The first frame is always an IDR picture. Pass `key` to request another.
	/// Fails with `Range` when the planes are not the configured size.
	pub fn encode(&mut self, frame: [PlaneRef<'_>; 3], key: bool, out: &mut Vec<u8>) -> Result<(), Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		self.load(&frame, width_mbs, height_mbs)?;
		let idr = self.frames == 0 || key;
		let frame_num = if idr { 0 } else { self.frame_num };
		let (mut qp, complexity) = match &self.spend {
			Spend::Fixed(qp) => (*qp, Vec::new()),
			Spend::Rate(control) => {
				let reference = (!idr).then_some(&self.reference);
				let complexity = macroblock::complexity(
					self.kernels,
					&self.src,
					reference,
					(width_mbs, height_mbs),
					self.workers.len(),
				);
				let total = *complexity.last().expect("a row of macroblocks");
				(control.qp(idr, total), complexity)
			}
		};
		let start = out.len();
		let mut first = true;
		loop {
			// QP rises on each retry, so this ends by QP 51.
			let limit = match &self.spend {
				Spend::Rate(control) if qp < 51 => control.room(idr),
				_ => f64::INFINITY,
			};
			// The first rows can cost far more than their complexity says, so an overrun stops the
			// picture only once half the complexity is coded, putting its bits at most twice too high.
			let over = |rows: usize, bits: usize| {
				bits as f64 > limit && 2 * complexity[rows - 1] >= complexity[complexity.len() - 1]
			};
			let rows = self.picture(idr, frame_num, qp, over, out)?;
			let Spend::Rate(control) = &mut self.spend else {
				break;
			};
			let mut bits = 8 * (out.len() - start);
			if let Some((rows, coded)) = rows {
				// What the picture would have taken, were its bits spread as its complexity is.
				let share = complexity[rows - 1].max(1) as f64 / complexity[complexity.len() - 1].max(1) as f64;
				bits = (coded as f64 / share) as usize;
			} else if bits as f64 <= limit {
				control.commit(idr, complexity[complexity.len() - 1], qp, bits);
				break;
			}
			qp = control.retry(idr, qp, bits, std::mem::take(&mut first));
			out.truncate(start);
		}
		self.pic.extend();
		std::mem::swap(&mut self.pic, &mut self.reference);
		if idr {
			self.idr_pic_id ^= 1;
		}
		self.frame_num = (frame_num + 1) % (1 << LOG2_MAX_FRAME_NUM);
		self.frames += 1;
		Ok(())
	}

	/// Codes the loaded frame at `qp` into the picture, appending its access unit to `out`. Stops
	/// after the first row of macroblocks where `over`, given the rows coded and their bits, is true,
	/// writing nothing and returning both.
	fn picture(
		&mut self,
		idr: bool,
		frame_num: u32,
		qp: u8,
		over: impl Fn(usize, usize) -> bool + Sync,
		out: &mut Vec<u8>,
	) -> Result<Option<(usize, usize)>, Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		let header = NaluHeader {
			ref_idc: 3,
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let kind = if idr { SliceType::I } else { SliceType::P };
		let mut slice = SliceHeaderBuilder::new(&self.sps, &self.pps, kind)
			.frame_num(frame_num)
			.slice_qp(qp.into());
		if idr {
			slice = slice.idr_pic_id(self.idr_pic_id);
		}
		let slice = slice.build(header)?;
		let mut w = slice_bits(&slice, header, &self.sps, &self.pps)?;

		self.mbs.reset(width_mbs, height_mbs);
		self.pic.tag = self.frames;
		self.pic.motion.reset(width_mbs * height_mbs);
		let params = [SliceParams {
			disable: 0,
			alpha_offset: 0,
			beta_offset: 0,
			chroma_qp_offset: [self.pps.chroma_qp_index_offset, self.pps.second_chroma_qp_index_offset],
		}];
		let ctx = Context {
			p: !idr,
			b: false,
			transform_8x8: self.pps.transform_8x8_mode,
			direct_8x8: self.sps.direct_8x8_inference,
			extended_levels: false,
			refs: [slice.num_ref_idx_l0_active, 0],
			left: [-1; 8],
			top: [-1; 8],
		};
		let mut skipped = 0;
		let stopped = rows::run(
			&mut self.workers,
			width_mbs,
			height_mbs,
			|worker, row| {
				let mut coder = Coder {
					src: &self.src,
					reference: (!idr).then_some(&self.reference),
					y: row.y,
					planes: &mut worker.planes,
					qp: qp.into(),
					lambda: ((f64::from(qp) - 12.0) / 6.0).exp2().round().max(1.0) as u32,
					luma: Quant::new(qp.into(), true),
					luma_ac: Quant::new(qp.into(), false),
					chroma_ac: Quant::new(chroma_qp(qp.into()), false),
					kernels: self.kernels,
					mc: &self.mc,
					max_vmv: self.max_vmv,
				};
				worker.bits.clear();
				for mx in 0..width_mbs {
					let around = row.around()?;
					let coded = coder.write(mx, &around, &ctx, &mut worker.mb, &mut worker.bits);
					match coded {
						Ok(coded) => row.push(coded),
						Err(err) => return Some(Err(err)),
					}
				}
				Some(Ok(()))
			},
			|worker, row, coded| {
				if let Err(err) = coded.and_then(|()| worker.bits.append(&ctx, &mut skipped, &mut w)) {
					return ControlFlow::Break(Err(err));
				}
				let rows = row.y + 1;
				if over(rows, w.len()) {
					return ControlFlow::Break(Ok((rows, w.len())));
				}
				for (addr, coded) in (row.y * width_mbs..).zip(row.done()) {
					coded.store(addr, self.pic.tag, &mut self.pic.motion, &mut self.mbs);
				}
				for (plane, coded) in self.pic.planes.iter_mut().zip(&worker.planes) {
					let samples = coded.height * coded.stride;
					plane.data[(PAD + row.y * coded.height) * plane.stride..][..samples]
						.copy_from_slice(&coded.data[PAD * coded.stride..][..samples]);
				}
				// The row below predicts from its own copy of this one's unfiltered samples.
				deblock::row(&mut self.pic.planes, &self.pic.motion, &self.mbs, &params, row.y);
				ControlFlow::Continue(())
			},
		);
		if let ControlFlow::Break(stopped) = stopped {
			return stopped.map(Some);
		}
		if skipped > 0 {
			w.ue(skipped)?;
		}

		if idr {
			self.sps.write(3, out)?;
			self.pps.write(3, out)?;
		}
		nal(header, &w.trailing(), out)?;
		Ok(None)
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
		&self.reference
	}
}

/// Each level with its MaxMBPS, its most frames a second (`1 / fR`), and its MaxBR in the 1000
/// bits (`cpbBrVclFactor`) that bound even a stream of VCL NAL units alone, and MinCR (Table A-1).
const LEVELS: [(Level, u64, u64, u64, u64); 19] = [
	(Level::L1, 1485, 172, 64, 2),
	(Level::L1_1, 3000, 172, 192, 2),
	(Level::L1_2, 6000, 172, 384, 2),
	(Level::L1_3, 11880, 172, 768, 2),
	(Level::L2, 11880, 172, 2000, 2),
	(Level::L2_1, 19800, 172, 4000, 2),
	(Level::L2_2, 20250, 172, 4000, 2),
	(Level::L3, 40500, 172, 10000, 2),
	(Level::L3_1, 108000, 172, 14000, 4),
	(Level::L3_2, 216000, 172, 20000, 4),
	(Level::L4, 245760, 172, 20000, 4),
	(Level::L4_1, 245760, 172, 50000, 2),
	(Level::L4_2, 522240, 172, 50000, 2),
	(Level::L5, 589824, 172, 135000, 2),
	(Level::L5_1, 983040, 172, 240000, 2),
	(Level::L5_2, 2073600, 172, 240000, 2),
	(Level::L6, 4177920, 300, 240000, 2),
	(Level::L6_1, 8355840, 300, 480000, 2),
	(Level::L6_2, 16711680, 300, 800000, 2),
];

/// The lowest level whose frame size, macroblock rate, and NAL unit size (Table A-1), and frame
/// interval (A.3.1's `fR`), hold frames of `width_mbs` by `height_mbs` macroblocks at `fps`,
/// every macroblock at its most bits, and whose `MaxBR` holds `bitrate`. No HRD parameters are
/// signaled, so a decoder assumes the level's; its `MaxCPB` is at least a second at `MaxBR`, so
/// it holds a bitrate's one-second buffer too.
///
/// A fixed QP bounds no bitrate or picture size, so without a `bitrate`, `MaxBR` and each access
/// unit's `MinCR` bound are left unchecked, as x264 leaves them in CQP without a VBV; with one,
/// rate control holds each access unit to [`au_bits`].
fn level(width_mbs: u32, height_mbs: u32, fps: (u32, u32), bitrate: Option<NonZeroU32>) -> Result<Level, Error> {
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
	let bits = bitrate.map_or(0, |bitrate| u64::from(bitrate.get()));
	for (level, max_mbps, max_fps, max_br, _) in LEVELS {
		let limits = Limits::new(Profile::Baseline, false, level)?;
		// MaxCPB, at cpbBrNalFactor's 1200 bits, is at least MaxBR at every level.
		debug_assert!(8 * limits.max_nal_bytes as u64 >= 1200 * max_br);
		let max_fs = u64::from(limits.max_fs);
		if frame <= max_fs
			&& w * w <= 8 * max_fs
			&& h * h <= 8 * max_fs
			&& rate <= max_mbps
			&& u64::from(fps.0) <= max_fps * u64::from(fps.1)
			&& bytes <= limits.max_nal_bytes
			&& bits <= 1000 * max_br
		{
			return Ok(level);
		}
	}
	Err(Error::Level)
}

/// Table A-1 entry for a level selected by the encoder.
fn limits(level: Level) -> (Level, u64, u64, u64, u64) {
	LEVELS
		.into_iter()
		.find(|row| row.0 == level)
		.expect("encoder level from LEVELS")
}

/// The most bits `level` lets the first access unit and each later one take, for pictures of
/// `macroblocks` at `fps`: `384 * Max(PicSizeInMbs, fR * MaxMBPS) / MinCR` bytes, and
/// `384 * MaxMBPS * (tr(n) - tr(n - 1)) / MinCR` (A.3.1).
fn au_bits(level: Level, fps: (u32, u32), macroblocks: u32) -> [f64; 2] {
	let (_, max_mbps, max_fps, _, min_cr) = limits(level);
	let (max_mbps, max_fps, min_cr) = (max_mbps as f64, max_fps as f64, min_cr as f64);
	let first = f64::from(macroblocks).max(max_mbps / max_fps);
	let later = max_mbps * f64::from(fps.1) / f64::from(fps.0);
	[first, later].map(|mbs| 8.0 * 384.0 * mbs / min_cr)
}

#[cfg(test)]
mod test;
