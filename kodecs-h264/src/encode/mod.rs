//! Constrained Baseline, Main or High at a fixed QP or a target bitrate, with bounded reference pictures.
#![forbid(unsafe_code)]

mod bits;
mod cabac;
pub(crate) mod cavlc;
mod colour;
mod halves;
mod intra;
mod kernels;
mod macroblock;
mod rate;
mod rows;
mod scroll;
mod slice;
mod transform;

pub use colour::{ColourDescription, ColourPrimaries, MatrixCoefficients, Signal, TransferCharacteristics};
pub use rate::Rate;

use std::num::{NonZeroU32, NonZeroUsize};
use std::ops::ControlFlow;
use std::sync::{Mutex, PoisonError};

use crate::Yuv420;
use crate::decode::deblock;
use crate::decode::macroblock::{Context, Mb};
use crate::decode::mc::{PAD, Plane};
use crate::decode::picture::{Format, Picture};
use crate::decode::state::{Mbs, SliceParams};
use crate::dpb::{Dpb, Late, Limits as DpbLimits, Mark, Picture as DpbPicture};
use crate::syntax::write::{nal, slice_bits};
use crate::syntax::{
	self, Error, Level, Limits, Marking, Mmco, Modification, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder,
	Restriction, SliceHeaderBuilder, SliceType, Sps, SpsBuilder, Timing, Vui,
};

use bits::Bits;
use cabac::Overflow;
use halves::Halves;
use kernels::INTRA;
use macroblock::{Coder, Source, Step};
use rate::Control;
use scroll::Scroll;
use slice::{Row, Slice};

/// The most bits a macroblock's `macroblock_layer()` may take in 8-bit 4:2:0, `128 + RawMbBits`
/// (A.3.1); one that would take more is coded as `I_PCM`, which takes fewer.
const MAX_MB_BITS: usize = 128 + 3072;

/// `frame_num`'s bits, `log2_max_frame_num_minus4 + 4`.
const LOG2_MAX_FRAME_NUM: u8 = 4;

/// What a [rendered](Source::rendered) frame scales its bits' weight by, and rounds inter residuals by.
///
/// A camera's residual goes on improving the frames predicted from it, so it rounds like an intra
/// one. A rendered block either stays, matching exactly already, or moves by a new fraction of a
/// sample that its last residual doesn't fit. Measured on kodecs-h264-reference's sources: this saves
/// the screens 10% and 18% and the slides 4% and 5% of BD-rate, and would cost the camera's 7%.
const RENDERED: (f64, u32) = (0.7, 12);

/// What a bit weighs against squared error at QP 12 in a camera's frame, and in a [rendered](Source::rendered) one.
///
/// Measured like [`RENDERED`] on the High profile. A camera's error goes on into later frames, so a bit weighs less than
/// the 0.85 of a frame coded alone: that cost 3% more BD-rate by PSNR. At QPs 22 to 37 the rendered sources gained
/// up to 4, but at live bitrates 2 did best.
const ERROR: [f64; 2] = [0.4, 2.0];

/// The QP up to which a rendered frame takes a camera's weight against SATD, and its rounding. Bits weigh the least they
/// can against SATD up to here, so only the rounding would differ, and live bitrates reach these QPs once a slide has
/// settled. There the wider rounding lost slides-1080p over 1 dB at both of its live bitrates. [`ERROR`] applies at
/// every QP.
const MIN_RENDERED_QP: u8 = 12;

/// The profile an [`Encoder`]'s stream conforms to, which decides the tools it codes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Profile {
	/// Constrained Baseline, which every H.264 decoder takes, coding with CAVLC.
	#[default]
	ConstrainedBaseline,
	/// Main, coding with CABAC, which takes fewer bits for the same quality and more time to decode.
	Main,
	/// High adds an 8x8 transform to Main and supports [adaptive quantization](Config::adaptive_quantization).
	High,
}

/// What [`Encoder::encode`] appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Encoded {
	/// Whether the access unit is an IDR picture behind its own parameter sets, where decoding can
	/// start: the first frame, and each one a key was requested for.
	pub keyframe: bool,
}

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
	/// The profile the stream conforms to, Constrained Baseline by default.
	///
	/// ```
	/// use kodecs_h264::encode::{Config, Profile};
	/// let mut config = Config::new(640, 360, (30, 1));
	/// config.profile = Profile::Main;
	/// ```
	pub profile: Profile,
	/// The maximum number of reference pictures, from 1 through 16.
	///
	/// The default is one, which keeps the single-reference fast path.
	pub max_num_ref_frames: u8,
	/// Lower the QP in flat areas of camera frames at a target bitrate. Requires [`Profile::High`].
	/// Off by default. On the reference camera sources it improves SSIM at the expense of PSNR and VMAF.
	/// [`Rate::Quantizer`] always keeps the requested QP, including after [`Encoder::set_rate`].
	pub adaptive_quantization: bool,
}

/// A bounded long-term reference slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LongTermSlot(u8);

impl LongTermSlot {
	/// Creates a slot in the H.264 long-term reference range.
	pub const fn new(index: u8) -> Option<Self> {
		if index < 16 { Some(Self(index)) } else { None }
	}

	/// The `long_term_frame_idx` carried in MMCO and list modification syntax.
	pub const fn index(self) -> u8 {
		self.0
	}
}

/// A long-term reference returned after its marking frame was encoded.
///
/// Pass this token to [`FrameControl::Recover`]. A token becomes invalid when its slot is marked
/// again, or when a recovery or keyframe clears all long-term slots. This prevents recovery from
/// silently using a picture the receiver did not acknowledge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LongTermReference {
	slot: LongTermSlot,
	tag: u64,
}

impl LongTermReference {
	/// The slot this reference occupies.
	pub const fn slot(self) -> LongTermSlot {
		self.slot
	}
}

/// How the next frame controls the reference picture buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FrameControl {
	/// Encode a normal P frame, or an IDR for the first frame.
	Normal,
	/// Request an IDR picture.
	Keyframe,
	/// Mark the coded picture in `slot` as a long-term reference.
	MarkLongTerm(LongTermSlot),
	/// Use the acknowledged long-term picture as the sole prediction reference. The recovery picture
	/// clears the receiver's DPB with MMCO 5, then becomes the new short-term prediction anchor. It
	/// invalidates every long-term token, so mark a new slot afterward and request a keyframe if this
	/// recovery picture is lost.
	Recover(LongTermReference),
}

impl Config {
	/// Constrained Baseline frames of `width` by `height` at `fps`, at QP 26.
	pub fn new(width: u32, height: u32, fps: (u32, u32)) -> Self {
		Self {
			width,
			height,
			fps,
			rate: Rate::default(),
			video_signal: None,
			threads: NonZeroUsize::MIN,
			profile: Profile::default(),
			max_num_ref_frames: 1,
			adaptive_quantization: false,
		}
	}

	/// The lowest level [`Encoder::new`] selects for this configuration, without allocating an
	/// encoder.
	///
	/// Fails with [`Error::Range`] on a QP over 51, an odd or zero size, a zero frame rate, or a
	/// frame rate numerator whose double overflows `u32`. Returns [`Error::Level`] on a size, frame
	/// rate, or bitrate past every level, and [`Error::Unsupported`] for adaptive quantization outside High.
	pub fn level(&self) -> Result<Level, Error> {
		if self.adaptive_quantization && self.profile != Profile::High {
			return Err(Error::Unsupported);
		}
		let (num, den) = self.fps;
		if num == 0
			|| den == 0
			|| num.checked_mul(2).is_none()
			|| self.width == 0
			|| self.height == 0
			|| !self.width.is_multiple_of(2)
			|| !self.height.is_multiple_of(2)
			|| !(1..=16).contains(&self.max_num_ref_frames)
		{
			return Err(Error::Range);
		}
		let bitrate = match self.rate {
			Rate::Quantizer(qp) if qp <= 51 => None,
			Rate::Quantizer(_) => return Err(Error::Range),
			Rate::Variable { bitrate } | Rate::Constant { bitrate } => Some(bitrate),
		};
		level(
			self.width.div_ceil(16),
			self.height.div_ceil(16),
			self.fps,
			bitrate,
			self.max_num_ref_frames,
		)
	}
}

/// How an [`Encoder`] picks each picture's QP.
enum Spend {
	Fixed(u8),
	Rate(Control),
}

/// An H.264 encoder writing Constrained Baseline, Main or High streams at a fixed QP or a target bitrate.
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
	/// The picture coded next, unless [`encode_control`](Self::encode_control) has yet to allocate it.
	pic: Option<Picture>,
	/// The reference pictures `dpb` holds, newest first.
	references: Vec<Reference>,
	/// Long-term slots hold the stable frame tag they acknowledge.
	long_term: [Option<LongTermReference>; 16],
	/// The long-term index limit last signalled to the decoder.
	long_limit: Option<u8>,
	/// The proven reference marking and list builder, kept in lockstep with `references`.
	dpb: Dpb<u64>,
	/// Reusable storage from a reference that left the DPB.
	spare_picture: Option<Picture>,
	spare_halves: Option<Halves>,
	/// How many macroblocks of each row of `pic` are [`fractional`](macroblock::Coded::fractional).
	fractional: Vec<usize>,
	max_vmv: i32,
	frame_num: u32,
	idr_pic_id: u32,
	mbs: Mbs,
	frames: u64,
	/// What each thread codes a row with.
	workers: Vec<Worker>,
}

struct Reference {
	picture: Picture,
	halves: Halves,
	scroll: Scroll,
}

/// Why a picture stopped.
enum Stop {
	/// This many rows of macroblocks took this many bits, over the most they may.
	Over(usize, usize),
	/// A macroblock took more than [`MAX_MB_BITS`].
	Overflow,
	Failed(Error),
}

impl From<Error> for Stop {
	fn from(err: Error) -> Self {
		Self::Failed(err)
	}
}

/// What a thread codes a row of macroblocks into.
struct Worker {
	/// The row's Y, Cb, and Cr, before the deblocking filter.
	planes: [Plane; 3],
	row: Row,
	/// The macroblock being written.
	mb: Mb,
}

impl Encoder {
	/// An encoder for `config`, failing with the same [`Error`] as [`Config::level`], or with
	/// [`Error::OutOfMemory`].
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
		let (profile, constraints) = match config.profile {
			// constraint_set0_flag and constraint_set1_flag: Constrained Baseline.
			Profile::ConstrainedBaseline => (syntax::Profile::Baseline, 0xc0),
			// constraint_set1_flag.
			Profile::Main => (syntax::Profile::Main, 0x40),
			Profile::High => (syntax::Profile::High, 0),
		};
		let (cabac, high) = (
			config.profile != Profile::ConstrainedBaseline,
			config.profile == Profile::High,
		);
		let log2_max_frame_num = if config.max_num_ref_frames == 16 {
			LOG2_MAX_FRAME_NUM + 1
		} else {
			LOG2_MAX_FRAME_NUM
		};
		let sps = SpsBuilder::new(profile, level)
			.constraint_flags(constraints)
			.resolution(config.width, config.height)
			.log2_max_frame_num(log2_max_frame_num)
			.pic_order_cnt(PicOrderCnt::Decode)
			.max_num_ref_frames(config.max_num_ref_frames)
			.gaps_in_frame_num_allowed(config.max_num_ref_frames > 1)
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
					max_dec_frame_buffering: config.max_num_ref_frames,
				}),
			})
			.build()?;
		// Start at the configured QP or the midpoint. Retunes code deltas from this same PPS.
		let init_qp = match spend {
			Spend::Fixed(qp) => qp,
			Spend::Rate(_) => 26,
		};
		let pps = PpsBuilder::new(&sps)
			.pic_init_qp(init_qp.into())
			.entropy_coding_mode(cabac)
			.transform_8x8_mode(high)
			.build()?;
		let format = Format::new(&sps)?;
		let width = 16 * width_mbs as usize;
		let threads = rows::most(width_mbs as usize, height_mbs as usize).min(config.threads.get());
		let worker = || {
			Ok(Worker {
				planes: [
					Plane::allocate(width, 16)?,
					Plane::allocate(width / 2, 8)?,
					Plane::allocate(width / 2, 8)?,
				],
				row: Row::new(cabac),
				mb: Mb::new(),
			})
		};
		let workers = std::iter::repeat_with(worker)
			.take(threads)
			.collect::<Result<_, Error>>()?;
		let mut dpb = Dpb::new(Late::Refuse);
		dpb.configure(&DpbLimits::new(&sps)?);
		Ok(Self {
			config,
			spend,
			pic: Some(Picture::new(&format, 0)?),
			references: Vec::new(),
			long_term: [None; 16],
			long_limit: None,
			dpb,
			spare_picture: None,
			spare_halves: None,
			fractional: vec![0; height_mbs as usize],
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

	/// Encodes `frame`, appending its access unit, as Annex B NAL units, to `out`. Clear `out`
	/// before each frame when it is used as a per-frame buffer.
	/// [`set_rate`](Self::set_rate) remains capped by the initial SPS level's `MaxBR`.
	/// The first frame is always an IDR picture. Pass `key` to request another.
	/// Fails with `Range` when the planes are not the configured size.
	///
	/// For an NV12 frame, lend its luma as `y` and split only its chroma, which is far cheaper
	/// than the encoding.
	pub fn encode(&mut self, frame: Yuv420<'_>, key: bool, out: &mut Vec<u8>) -> Result<Encoded, Error> {
		self.encode_control(
			frame,
			if key {
				FrameControl::Keyframe
			} else {
				FrameControl::Normal
			},
			out,
		)
	}

	/// Encodes `frame` with explicit reference-buffer control.
	///
	/// `Recover` validates the returned long-term token and makes that acknowledged picture the
	/// only active list-0 reference for the frame.
	///
	/// Call [`long_term`](Self::long_term) after a successful `MarkLongTerm` frame and retain the
	/// returned token until the receiver acknowledges that access unit.
	pub fn encode_control(
		&mut self,
		frame: Yuv420<'_>,
		control: FrameControl,
		out: &mut Vec<u8>,
	) -> Result<Encoded, Error> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		let mut src = Source::new(frame, (self.config.width as usize, self.config.height as usize))?;
		let idr = self.frames == 0 || matches!(control, FrameControl::Keyframe);
		let mark_long = match control {
			FrameControl::MarkLongTerm(slot) => Some(slot),
			_ => None,
		};
		let recover = match control {
			FrameControl::Recover(reference) => Some(reference),
			_ => None,
		};
		if let Some(reference) = recover {
			let Some(current) = self.long_term[usize::from(reference.slot.0)] else {
				return Err(Error::Reference);
			};
			if current != reference || !self.references.iter().any(|it| it.picture.tag() == reference.tag) {
				return Err(Error::Reference);
			}
		}
		if let Some(slot) = mark_long
			&& usize::from(slot.0) >= usize::from(self.config.max_num_ref_frames)
		{
			return Err(Error::Range);
		}
		if idr && mark_long.is_some_and(|slot| slot.0 != 0) {
			return Err(Error::Range);
		}
		let frame_num = if idr { 0 } else { self.frame_num };
		let marking = if idr {
			Marking::Idr(false, mark_long.is_some())
		} else if let Some(slot) = mark_long {
			let mut ops = Vec::new();
			let full = self.references.len() >= usize::from(self.config.max_num_ref_frames);
			if self.long_limit != Some(self.config.max_num_ref_frames) {
				ops.push(Mmco::MaxLong(u32::from(self.config.max_num_ref_frames)));
			}
			if full && self.long_term[usize::from(slot.0)].is_none() {
				// An expiring frame is the oldest too.
				let oldest = self.short_term().map(|frame| self.age(frame_num, frame)).max();
				ops.push(Mmco::ForgetShort(oldest.ok_or(Error::Reference)?));
			} else {
				ops.extend(self.expiring(frame_num));
			}
			ops.push(Mmco::CurrentToLong(u32::from(slot.0)));
			Marking::Adaptive(ops)
		} else if recover.is_some() {
			Marking::Adaptive(vec![Mmco::ForgetAll])
		} else if let Some(forget) = self.expiring(frame_num) {
			// The window would drop it only from a full buffer, and this leaves room in one.
			Marking::Adaptive(vec![forget])
		} else {
			Marking::Sliding
		};
		// Staged like everything a failed frame must leave alone.
		let mut next_dpb = self.dpb.clone();
		if idr {
			next_dpb.clear();
			next_dpb.configure(&DpbLimits::new(&self.sps)?);
		}
		let mark = next_dpb.mark(frame_num, &marking)?;
		if recover.is_some() {
			next_dpb.flush(&mut Vec::new());
		}
		// Finish the staged DPB update before writing bytes or committing rate control.
		let tag = self.frames;
		next_dpb.store(
			DpbPicture {
				// memory_management_control_operation 5 starts the numbers over (7.4.3).
				frame_num: if recover.is_some() { 0 } else { frame_num },
				poc: order_count(tag),
				mark,
			},
			Some(tag),
			&mut Vec::new(),
		)?;
		let active_refs = if idr {
			0
		} else if recover.is_some() {
			1
		} else {
			self.references.len()
		};
		let modification = recover.map(|reference| {
			vec![Modification {
				idc: 2,
				value: u32::from(reference.slot.0),
			}]
		});
		// Stage list 0 as indices. A failed frame, including a recovery, must
		// leave the stored references untouched.
		let mut indices = [0; 16];
		let order = &mut indices[..active_refs];
		self.reference_order(frame_num, order, modification.as_deref())?;
		let (mut qp, complexity, room) = match &self.spend {
			Spend::Fixed(qp) => (*qp, Vec::new(), f64::INFINITY),
			Spend::Rate(control) => {
				let reference = order.first().map(|&index| {
					let reference = &self.references[index];
					(&reference.picture, src.rendered.then_some(&reference.scroll))
				});
				let complexity =
					macroblock::complexity(&mut src, reference, (width_mbs, height_mbs), self.workers.len());
				let total = *complexity.last().expect("a row of macroblocks");
				let (qp, room) = control.plan(idr, src.rendered, total);
				(qp, complexity, room)
			}
		};
		if self.config.adaptive_quantization && matches!(self.spend, Spend::Rate(_)) && qp < 51 {
			src.adapt((width_mbs, height_mbs))?;
		}
		if self.pic.is_none() {
			self.pic = Some(Picture::new(&Format::new(&self.sps)?, self.frames)?);
		}
		let start = out.len();
		let mut retries = 0;
		loop {
			// QP rises on each retry, so this ends by QP 51.
			let limit = if qp < 51 { room } else { f64::INFINITY };
			// The first rows can cost far more than their complexity says, so an overrun stops the
			// picture only once half the complexity is coded, putting its bits at most twice too high.
			let over = |rows: usize, bits: usize| {
				bits as f64 > limit && 2 * complexity[rows - 1] >= complexity[complexity.len() - 1]
			};
			let coded = self.picture(
				&src,
				idr,
				frame_num,
				qp,
				order,
				modification.as_deref(),
				&marking,
				over,
				out,
			);
			let rows = coded.inspect_err(|_| out.truncate(start))?;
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
			qp = Control::retry(idr, src.rendered, qp, bits, room, retries);
			retries += 1;
			out.truncate(start);
		}
		self.pic.as_mut().expect("working picture").extend();
		let mut halves = self
			.spare_halves
			.take()
			.unwrap_or_else(|| Halves::new(&self.pic.as_ref().expect("working picture").planes[0]));
		halves.reset(&self.fractional, width_mbs);
		self.references.insert(
			0,
			Reference {
				picture: self.pic.take().expect("working picture"),
				halves,
				scroll: Scroll::default(),
			},
		);
		self.dpb = next_dpb;
		if idr {
			self.references.retain(|reference| reference.picture.tag() == tag);
			self.long_term = [None; 16];
			self.long_limit = mark_long.map(|_| 1);
		}
		if recover.is_some() {
			self.long_term = [None; 16];
			self.long_limit = None;
		}
		if let Some(slot) = mark_long {
			self.long_term[usize::from(slot.0)] = Some(LongTermReference { slot, tag });
			if !idr {
				self.long_limit = Some(self.config.max_num_ref_frames);
			}
		}
		self.prune_references();
		// Without a spare, the next frame allocates one, so that failing to costs that frame, not this one.
		self.pic = self.spare_picture.take();
		if idr {
			self.idr_pic_id ^= 1;
		}
		self.frame_num = if recover.is_some() {
			1
		} else {
			(frame_num + 1) % (1 << self.sps.log2_max_frame_num)
		};
		self.frames += 1;
		Ok(Encoded { keyframe: idr })
	}

	/// Returns the current token for `slot`, if a marked frame exists there.
	pub fn long_term(&self, slot: LongTermSlot) -> Option<LongTermReference> {
		self.long_term[usize::from(slot.0)]
	}

	/// The `frame_num` of each short-term reference.
	fn short_term(&self) -> impl Iterator<Item = u32> {
		self.dpb
			.frames()
			.filter(|frame| frame.mark == Mark::Short)
			.map(|frame| frame.frame_num)
	}

	/// `difference_of_pic_nums_minus1` from the picture `frame_num` back to the short-term reference `other` (7.4.3.3).
	fn age(&self, frame_num: u32, other: u32) -> u32 {
		let max_frame_num = 1 << self.sps.log2_max_frame_num;
		(frame_num + max_frame_num - other - 1) % max_frame_num
	}

	/// The command of the picture `frame_num` that forgets the short-term reference whose number the next picture takes, if
	/// there is one: no two may share theirs (7.4.3). Long-term marks let one stay that long, as they don't slide the
	/// window.
	fn expiring(&self, frame_num: u32) -> Option<Mmco> {
		let next = (frame_num + 1) % (1 << self.sps.log2_max_frame_num);
		self.short_term()
			.find(|&number| number == next)
			.map(|number| Mmco::ForgetShort(self.age(frame_num, number)))
	}

	/// The indices in the order of the `RefPicList0` a decoder builds for the picture `frame_num` (8.2.4), before
	/// that picture marks any.
	fn reference_order(
		&self,
		frame_num: u32,
		order: &mut [usize],
		modification: Option<&[Modification]>,
	) -> Result<(), Error> {
		if order.is_empty() {
			return Ok(());
		}
		let header = SliceHeaderBuilder::new(&self.sps, &self.pps, SliceType::P)
			.frame_num(frame_num)
			.num_ref_idx_l0_active(u8::try_from(order.len()).map_err(|_| Error::Range)?)
			.modification_l0(modification.map(<[_]>::to_vec))
			.build(header(false))?;
		let [list, _] = self.dpb.lists(&header, order_count(self.frames))?;
		for (index, entry) in order.iter_mut().zip(list) {
			let tag = entry.and_then(|frame| frame.handle).ok_or(Error::Reference)?;
			*index = self
				.references
				.iter()
				.position(|it| it.picture.tag() == *tag)
				.ok_or(Error::Reference)?;
		}
		Ok(())
	}

	/// Drops handles the staged DPB released.
	fn prune_references(&mut self) {
		let tags: Vec<_> = self.dpb.frames().filter_map(|frame| frame.handle.copied()).collect();
		let mut references = std::mem::take(&mut self.references);
		let mut kept = Vec::with_capacity(references.len());
		for reference in references.drain(..) {
			if tags.contains(&reference.picture.tag()) {
				kept.push(reference);
			} else if self.spare_picture.is_none() {
				self.spare_picture = Some(reference.picture);
				self.spare_halves = Some(reference.halves);
			}
		}
		self.references = kept;
		for slot in &mut self.long_term {
			if slot.is_some_and(|reference| !tags.contains(&reference.tag)) {
				*slot = None;
			}
		}
	}

	/// Codes `src` at `qp` into the picture, appending its access unit to `out`. Stops after the first
	/// row of macroblocks where `over`, given the rows coded and their bits, is true, writing nothing
	/// and returning both.
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters and row budget")]
	fn picture(
		&mut self,
		src: &Source<'_>,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
		over: impl Fn(usize, usize) -> bool + Sync,
		out: &mut Vec<u8>,
	) -> Result<Option<(usize, usize)>, Error> {
		let mut attempt =
			|exact| self.attempt(src, idr, frame_num, qp, order, modification, marking, exact, &over, out);
		let coded = match attempt(false) {
			// Rare: a macroblock near the most bits it may take, after rows that taught CABAC to expect another.
			Err(Stop::Overflow) => attempt(true),
			coded => coded,
		};
		match coded {
			Ok(()) => Ok(None),
			Err(Stop::Over(rows, bits)) => Ok(Some((rows, bits))),
			Err(Stop::Failed(err)) => Err(err),
			Err(Stop::Overflow) => unreachable!("exact states count a macroblock's bits exactly"),
		}
	}

	/// [`picture`](Self::picture), stopping too at a macroblock CABAC takes too many bits for, unless `exact`.
	///
	/// Rows analysed at once can't know the states CABAC reaches at the end of the one above, so they
	/// judge which macroblocks to code as `I_PCM` by the slice's first states. With `exact`, one thread
	/// analyses each row once the rows above are written, from the states they left.
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters, and how to attempt it")]
	fn attempt(
		&mut self,
		src: &Source<'_>,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
		exact: bool,
		over: &(impl Fn(usize, usize) -> bool + Sync),
		out: &mut Vec<u8>,
	) -> Result<(), Stop> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		let header = header(idr);
		let kind = if idr { SliceType::I } else { SliceType::P };
		let mut slice = SliceHeaderBuilder::new(&self.sps, &self.pps, kind)
			.frame_num(frame_num)
			.slice_qp(qp.into());
		if idr {
			slice = slice.idr_pic_id(self.idr_pic_id);
		} else {
			slice = slice
				.num_ref_idx_l0_active(u8::try_from(order.len().max(1)).map_err(|_| Error::Range)?)
				.modification_l0(modification.map(|ops| ops.to_vec()));
		}
		slice = slice.marking(marking.clone());
		let slice = slice.build(header)?;
		let slice_header = slice_bits(&slice, header, &self.sps, &self.pps)?;

		self.mbs.reset_picture(width_mbs, height_mbs)?;
		let pic = self.pic.as_mut().expect("working picture");
		pic.tag = self.frames;
		pic.motion.reset_motion(width_mbs * height_mbs)?;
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
		let (weight, rounding) = if src.rendered && qp > MIN_RENDERED_QP {
			RENDERED
		} else {
			(1.0, INTRA)
		};
		let error = ERROR[usize::from(src.rendered)];
		let step = |qp| Step::new(qp, weight, error, rounding);
		let uniform = step(qp);
		// QP 51 is the last resort for a picture that must be small, even in flat areas.
		let adapted = (qp < 51 && !src.lower.is_empty())
			.then(|| std::array::from_fn::<_, { macroblock::MAX_ADAPT }, _>(|i| step(qp.saturating_sub(i as u8 + 1))));
		let mut slice = Slice::new(self.pps.entropy_coding_mode, slice_header, &ctx, qp.into())?;
		let states = slice.states();
		let bits = states.as_ref().map_or_else(
			|| Bits::cavlc(ctx.refs[0]),
			|states| Bits::cabac(ctx.p, ctx.transform_8x8, ctx.refs[0], states),
		);
		let states = Mutex::new(states);
		// Resolve each index once per attempt, outside the macroblock loop.
		let mut ordered;
		let references: &[&Reference] = if let Some(&first) = order.first() {
			ordered = [&self.references[first]; 16];
			for (slot, &index) in ordered.iter_mut().zip(order) {
				*slot = &self.references[index];
			}
			&ordered[..order.len()]
		} else {
			&[]
		};
		let threads = if exact { 1 } else { self.workers.len() };
		// The last macroblock's before the row.
		let mut last_qp = qp;
		let stopped = rows::run(
			&mut self.workers[..threads],
			width_mbs,
			height_mbs,
			|worker, row| {
				// One thread does better to interpolate each band just before it reads it.
				if !idr && threads > 1 {
					for reference in references {
						reference.halves.fill(&reference.picture.planes[0]);
					}
				}
				let mut coder = Coder {
					src,
					references,
					y: row.y,
					planes: &mut worker.planes,
					step: &uniform,
					bits: &bits,
					max_vmv: self.max_vmv,
					high: self.pps.transform_8x8_mode,
				};
				worker
					.row
					.clear(states.lock().unwrap_or_else(PoisonError::into_inner).as_ref());
				for mx in 0..width_mbs {
					let around = row.around()?;
					if let Some(steps) = &adapted {
						coder.step = match src.lower[row.y * width_mbs + mx] {
							0 => &uniform,
							n => &steps[usize::from(n - 1)],
						};
					}
					match coder.write(mx, &around, &ctx, &mut worker.mb, &mut worker.row) {
						Ok(coded) => row.push(coded),
						Err(err) => return Some(Err(err)),
					}
				}
				Some(Ok(()))
			},
			|worker, row, coded| {
				match coded.and_then(|()| slice.append(&ctx, &worker.row)) {
					Ok(Ok(())) => {}
					Ok(Err(Overflow)) => return ControlFlow::Break(Stop::Overflow),
					Err(err) => return ControlFlow::Break(Stop::Failed(err)),
				}
				if exact {
					*states.lock().unwrap_or_else(PoisonError::into_inner) = slice.states();
				}
				let (rows, bits) = (row.y + 1, slice.bits());
				if over(rows, bits) {
					return ControlFlow::Break(Stop::Over(rows, bits));
				}
				self.fractional[row.y] = row.done().filter(|coded| coded.fractional()).count();
				for (addr, coded) in (row.y * width_mbs..).zip(row.done()) {
					coded.store(addr, &mut last_qp, &mut pic.motion, &mut self.mbs);
				}
				for (plane, coded) in pic.planes.iter_mut().zip(&worker.planes) {
					let samples = coded.height * coded.stride;
					plane.data[(PAD + row.y * coded.height) * plane.stride..][..samples]
						.copy_from_slice(&coded.data[PAD * coded.stride..][..samples]);
				}
				// The row below predicts from its own copy of this one's unfiltered samples.
				deblock::row(&mut pic.planes, &pic.motion, &self.mbs, &params, row.y);
				ControlFlow::Continue(())
			},
		);
		if let ControlFlow::Break(stopped) = stopped {
			return Err(stopped);
		}

		if idr {
			self.sps.write(3, out)?;
			self.pps.write(3, out)?;
		}
		nal(header, &slice.finish(width_mbs * height_mbs)?, out)?;
		Ok(())
	}

	/// The picture a decoder outputs for the last frame [`encode`](Self::encode) coded, deblocked
	/// and cropped, tagged with that frame's index from 0.
	pub fn reconstruction(&self) -> &Picture {
		self.references
			.first()
			.map(|reference| &reference.picture)
			.or(self.pic.as_ref())
			.expect("a reference after every frame, and a working picture before the first")
	}
}

/// The NAL unit header of a picture's slice. Every picture is a reference.
fn header(idr: bool) -> NaluHeader {
	NaluHeader {
		ref_idc: 3,
		type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
	}
}

/// The `PicOrderCnt` the encoder's buffer takes for frame `index`, which only has to follow the last.
fn order_count(index: u64) -> i32 {
	i32::try_from(index).unwrap_or(i32::MAX)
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
fn level(
	width_mbs: u32,
	height_mbs: u32,
	fps: (u32, u32),
	bitrate: Option<NonZeroU32>,
	max_num_ref_frames: u8,
) -> Result<Level, Error> {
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
		// Main's limits are Baseline's.
		let limits = Limits::new(syntax::Profile::Baseline, false, level)?;
		// MaxCPB, at cpbBrNalFactor's 1200 bits, is at least MaxBR at every level.
		debug_assert!(8 * limits.max_nal_bytes as u64 >= 1200 * max_br);
		let max_fs = u64::from(limits.max_fs);
		if frame <= max_fs
			&& frame * u64::from(max_num_ref_frames) <= u64::from(limits.max_dpb_mbs)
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
