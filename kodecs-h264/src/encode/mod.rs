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
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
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
#[cfg(not(target_arch = "wasm32"))]
use macroblock::OwnedSource;
use macroblock::{Coded, Coder, Complexity, Source, SourceView, Step};
use rate::Control;
use rows::Around;
#[cfg(not(target_arch = "wasm32"))]
use rows::{Grid, OrderedQueue, Pool, Task};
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
	/// the same stream, more of them in less time. The default is 1, which starts no threads and
	/// allocates no worker pool.
	///
	/// With more than one thread on native targets, the encoder lazily starts `threads - 1`
	/// persistent worker threads on the first `encode` call, keeps reusable wavefront grids and row
	/// buffers across frames (at 1080p on 8 threads, roughly 8 MiB of reused buffers and 7 idle
	/// threads per live encoder), and joins every thread on `Drop`. If the system refuses to start
	/// a worker thread, encoding continues with the threads that did start (down to the caller
	/// alone) rather than failing the frame. On `wasm32`, encoding always runs single-threaded
	/// without a pool.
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
	references: Vec<Arc<Reference>>,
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
	/// Effective worker thread count (1 on `wasm32` or single-threaded configs).
	threads: usize,
	/// Scratch buffers for single-threaded encoding and exact CABAC overflow retries.
	worker: Worker,
	/// Reusable two-row neighbor buffer for the single-threaded fast path.
	prev_coded: Vec<Coded>,
	cur_coded: Vec<Coded>,
	/// Persistent worker pool and reusable frame/wavefront storage, lazily started when `threads > 1`.
	#[cfg(not(target_arch = "wasm32"))]
	pool: Option<EncodePool>,
}

/// Reusable heap slot for large per-attempt coding tables (`Bits`, `States`, adapted `Step`s),
/// keeping `Arc<AttemptTask>` small and avoiding per-attempt large infallible allocations.
#[cfg(not(target_arch = "wasm32"))]
struct AttemptParams {
	uniform: Step,
	adapted: Option<[Step; macroblock::MAX_ADAPT]>,
	bits: Bits,
	init_states: Option<cabac::States>,
}

/// Persistent multi-threaded resources held by [`Encoder`] only when `threads > 1`.
#[cfg(not(target_arch = "wasm32"))]
struct EncodePool {
	pool: Pool<Mb>,
	source: Arc<OwnedSource>,
	coded_grid: Arc<Grid<Coded>>,
	complexity_grid: Arc<Grid<[i32; 2]>>,
	free_rows: Vec<Row>,
	free_planes: Vec<[Plane; 3]>,
	params_buf: Vec<AttemptParams>,
}

#[cfg(not(target_arch = "wasm32"))]
impl EncodePool {
	fn new(threads: usize, width_mbs: usize, height_mbs: usize, cabac: bool) -> Result<Self, Error> {
		Self::new_with_spawner(threads, width_mbs, height_mbs, cabac, |f| {
			std::thread::Builder::new().name("kodecs-h264".into()).spawn(f)
		})
	}

	fn new_with_spawner(
		threads: usize,
		width_mbs: usize,
		height_mbs: usize,
		cabac: bool,
		spawn: impl FnMut(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
	) -> Result<Self, Error> {
		let source = Arc::new(OwnedSource::allocate(width_mbs, height_mbs)?);
		let coded_grid = Arc::new(Grid::new(width_mbs, height_mbs)?);
		let complexity_grid = Arc::new(Grid::new(width_mbs, height_mbs)?);
		let slots = (2 * threads).min(threads + 4).min(height_mbs).max(threads);
		let width = 16 * width_mbs;
		let mut free_rows = Vec::new();
		free_rows.try_reserve_exact(slots).map_err(|_| Error::OutOfMemory)?;
		for _ in 0..slots {
			free_rows.push(Row::new(cabac));
		}
		let mut free_planes = Vec::new();
		free_planes.try_reserve_exact(slots).map_err(|_| Error::OutOfMemory)?;
		for _ in 0..slots {
			free_planes.push([
				Plane::allocate(width, 16)?,
				Plane::allocate(width / 2, 8)?,
				Plane::allocate(width / 2, 8)?,
			]);
		}
		let mut params_buf = Vec::new();
		params_buf.try_reserve_exact(1).map_err(|_| Error::OutOfMemory)?;
		let pool = Pool::new_with_spawner(threads - 1, Mb::new, spawn)?;
		Ok(Self {
			pool,
			source,
			coded_grid,
			complexity_grid,
			free_rows,
			free_planes,
			params_buf,
		})
	}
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

/// Per-attempt slice and quantization setup shared by the single- and multi-threaded paths.
struct AttemptSetup {
	header: NaluHeader,
	params: [SliceParams; 1],
	ctx: Context,
	uniform: Step,
	adapted: Option<[Step; macroblock::MAX_ADAPT]>,
	slice: Slice,
	states: Option<cabac::States>,
	bits: Bits,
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
		let threads = if cfg!(target_arch = "wasm32") {
			1
		} else {
			rows::most(width_mbs as usize, height_mbs as usize).min(config.threads.get())
		};
		let worker = Worker {
			planes: [
				Plane::allocate(width, 16)?,
				Plane::allocate(width / 2, 8)?,
				Plane::allocate(width / 2, 8)?,
			],
			row: Row::new(cabac),
			mb: Mb::new(),
		};
		let mut fractional = Vec::new();
		fractional
			.try_reserve_exact(height_mbs as usize)
			.map_err(|_| Error::OutOfMemory)?;
		fractional.resize(height_mbs as usize, 0);
		let mut prev_coded = Vec::new();
		prev_coded
			.try_reserve_exact(width_mbs as usize)
			.map_err(|_| Error::OutOfMemory)?;
		let mut cur_coded = Vec::new();
		cur_coded
			.try_reserve_exact(width_mbs as usize)
			.map_err(|_| Error::OutOfMemory)?;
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
			fractional,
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
			threads,
			worker,
			prev_coded,
			cur_coded,
			#[cfg(not(target_arch = "wasm32"))]
			pool: None,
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
		let size = (self.config.width as usize, self.config.height as usize);
		let idr = self.frames == 0 || matches!(control, FrameControl::Keyframe);
		let mark_long = match control {
			FrameControl::MarkLongTerm(slot) => Some(slot),
			_ => None,
		};
		let recover = match control {
			FrameControl::Recover(reference) => Some(reference),
			_ => None,
		};
		// Validate frame planes before touching any encoder state or starting a pool.
		let mut single_src = if self.threads == 1 {
			Some(Source::new(frame, size)?)
		} else {
			macroblock::validate_frame(frame, size)?;
			None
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

		#[cfg(not(target_arch = "wasm32"))]
		let use_pool = self.threads > 1;
		#[cfg(target_arch = "wasm32")]
		let use_pool = false;

		let (mut qp, complexity, room, rendered) = if use_pool {
			#[cfg(not(target_arch = "wasm32"))]
			{
				if self.pool.is_none() {
					self.pool = Some(EncodePool::new(
						self.threads,
						width_mbs,
						height_mbs,
						self.pps.entropy_coding_mode,
					)?);
				}
				let pool = self.pool.as_mut().expect("initialized pool");
				let rendered = {
					let src = Arc::get_mut(&mut pool.source).expect("sole owner of source");
					src.load(frame, size)?;
					src.rendered
				};
				let (qp, complexity, room) = match &self.spend {
					Spend::Fixed(qp) => (
						*qp,
						Complexity {
							rows: Vec::new(),
							intra: 0,
							new: 0,
						},
						f64::INFINITY,
					),
					Spend::Rate(control) => {
						let reference = order.first().map(|&index| Arc::clone(&self.references[index]));
						let complexity = macroblock::complexity_parallel(
							&pool.pool,
							&mut self.worker.mb,
							&mut pool.source,
							&mut pool.complexity_grid,
							reference,
							(width_mbs, height_mbs),
						)?;
						let (qp, room) =
							control.plan(idr, rendered, complexity.total(), complexity.intra, complexity.new);
						(qp, complexity, room)
					}
				};
				if self.config.adaptive_quantization && matches!(self.spend, Spend::Rate(_)) && qp < 51 {
					Arc::get_mut(&mut pool.source)
						.expect("sole owner of source")
						.adapt((width_mbs, height_mbs))?;
				}
				(qp, complexity, room, rendered)
			}
			#[cfg(target_arch = "wasm32")]
			unreachable!()
		} else {
			let src = single_src.as_mut().expect("single-threaded source");
			let (qp, complexity, room) = match &self.spend {
				Spend::Fixed(qp) => (
					*qp,
					Complexity {
						rows: Vec::new(),
						intra: 0,
						new: 0,
					},
					f64::INFINITY,
				),
				Spend::Rate(control) => {
					let reference = order.first().map(|&index| {
						let reference = &self.references[index];
						(&reference.picture, src.rendered.then_some(&reference.scroll))
					});
					let complexity = macroblock::complexity_single(src, reference, (width_mbs, height_mbs))?;
					let (qp, room) =
						control.plan(idr, src.rendered, complexity.total(), complexity.intra, complexity.new);
					(qp, complexity, room)
				}
			};
			if self.config.adaptive_quantization && matches!(self.spend, Spend::Rate(_)) && qp < 51 {
				src.adapt((width_mbs, height_mbs))?;
			}
			let rendered = src.rendered;
			(qp, complexity, room, rendered)
		};

		if self.pic.is_none() {
			self.pic = Some(Picture::new(&Format::new(&self.sps)?, self.frames)?);
		}
		let start = out.len();
		let mut retries = 0;
		loop {
			// QP rises on each retry, so this ends by QP 51.
			let limit = if qp < 51 { room } else { f64::INFINITY };
			let coded = if use_pool {
				#[cfg(not(target_arch = "wasm32"))]
				{
					self.picture_parallel(
						idr,
						frame_num,
						qp,
						order,
						modification.as_deref(),
						&marking,
						limit,
						&complexity.rows,
						out,
					)
				}
				#[cfg(target_arch = "wasm32")]
				unreachable!()
			} else {
				let src = single_src.as_ref().expect("single-threaded source");
				self.picture_single(
					src.as_view(),
					idr,
					frame_num,
					qp,
					order,
					modification.as_deref(),
					&marking,
					limit,
					&complexity.rows,
					out,
				)
			};
			let rows = coded.inspect_err(|_| out.truncate(start))?;
			let Spend::Rate(control) = &mut self.spend else {
				break;
			};
			let mut bits = 8 * (out.len() - start);
			if let Some((rows, coded)) = rows {
				// What the picture would have taken, were its bits spread as its complexity is.
				let share = complexity.rows[rows - 1].max(1) as f64 / complexity.total().max(1) as f64;
				bits = (coded as f64 / share) as usize;
			} else if bits as f64 <= limit {
				control.commit(idr, complexity.total(), complexity.new, qp, bits);
				break;
			}
			qp = Control::retry(idr, rendered, qp, bits, room, retries);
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
			Arc::new(Reference {
				picture: self.pic.take().expect("working picture"),
				halves,
				scroll: Scroll::default(),
			}),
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
			} else if self.spare_picture.is_none()
				&& let Ok(reference) = Arc::try_unwrap(reference)
			{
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

	/// Codes `src` at `qp` on one thread, retrying with exact CABAC states on overflow.
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters and row budget")]
	fn picture_single(
		&mut self,
		src: SourceView<'_>,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
		limit: f64,
		complexity: &[u64],
		out: &mut Vec<u8>,
	) -> Result<Option<(usize, usize)>, Error> {
		let mut attempt = |exact| {
			self.attempt_single(
				src,
				idr,
				frame_num,
				qp,
				order,
				modification,
				marking,
				exact,
				limit,
				complexity,
				out,
			)
		};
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

	/// Codes the frame loaded in `self.pool.source` at `qp` across the persistent worker pool,
	/// falling back to a single-threaded exact pass on CABAC overflow.
	#[cfg(not(target_arch = "wasm32"))]
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters and row budget")]
	fn picture_parallel(
		&mut self,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
		limit: f64,
		complexity: &[u64],
		out: &mut Vec<u8>,
	) -> Result<Option<(usize, usize)>, Error> {
		let coded =
			match self.attempt_parallel(idr, frame_num, qp, order, modification, marking, limit, complexity, out) {
				Err(Stop::Overflow) => {
					let source = Arc::clone(&self.pool.as_ref().expect("initialized pool").source);
					self.attempt_single(
						source.as_view(),
						idr,
						frame_num,
						qp,
						order,
						modification,
						marking,
						true,
						limit,
						complexity,
						out,
					)
				}
				coded => coded,
			};
		match coded {
			Ok(()) => Ok(None),
			Err(Stop::Over(rows, bits)) => Ok(Some((rows, bits))),
			Err(Stop::Failed(err)) => Err(err),
			Err(Stop::Overflow) => unreachable!("exact states count a macroblock's bits exactly"),
		}
	}

	/// Builds the slice header, resets picture state, and prepares per-attempt coding parameters.
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters")]
	fn prepare_attempt(
		&mut self,
		rendered: bool,
		lower_empty: bool,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
	) -> Result<AttemptSetup, Stop> {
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
		let (weight, rounding) = if rendered && qp > MIN_RENDERED_QP {
			RENDERED
		} else {
			(1.0, INTRA)
		};
		let error = ERROR[usize::from(rendered)];
		let step = |qp| Step::new(qp, weight, error, rounding);
		let uniform = step(qp);
		// QP 51 is the last resort for a picture that must be small, even in flat areas.
		let adapted = (qp < 51 && !lower_empty)
			.then(|| std::array::from_fn::<_, { macroblock::MAX_ADAPT }, _>(|i| step(qp.saturating_sub(i as u8 + 1))));
		let slice = Slice::new(self.pps.entropy_coding_mode, slice_header, &ctx, qp.into())?;
		let states = slice.states();
		let bits = states.as_ref().map_or_else(
			|| Bits::cavlc(ctx.refs[0]),
			|states| Bits::cabac(ctx.p, ctx.transform_8x8, ctx.refs[0], states),
		);
		Ok(AttemptSetup {
			header,
			params,
			ctx,
			uniform,
			adapted,
			slice,
			states,
			bits,
		})
	}

	/// Single-threaded attempt with a reusable two-row neighbor buffer (no `OnceLock`, `Mutex`, or
	/// thread pool). Also used for `exact` CABAC overflow retries.
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters, and how to attempt it")]
	fn attempt_single(
		&mut self,
		src: SourceView<'_>,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
		exact: bool,
		limit: f64,
		complexity: &[u64],
		out: &mut Vec<u8>,
	) -> Result<(), Stop> {
		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		let AttemptSetup {
			header,
			params,
			ctx,
			uniform,
			adapted,
			mut slice,
			mut states,
			bits,
		} = self.prepare_attempt(
			src.rendered,
			src.lower.is_empty(),
			idr,
			frame_num,
			qp,
			order,
			modification,
			marking,
		)?;
		// Resolve each index once per attempt, outside the macroblock loop.
		let mut ordered;
		let references: &[&Reference] = if let Some(&first) = order.first() {
			ordered = [&*self.references[first]; 16];
			for (slot, &index) in ordered.iter_mut().zip(order) {
				*slot = &self.references[index];
			}
			&ordered[..order.len()]
		} else {
			&[]
		};
		let pic = self.pic.as_mut().expect("working picture");
		let mut last_qp = qp;
		self.prev_coded.clear();
		for y in 0..height_mbs {
			self.cur_coded.clear();
			self.worker.row.clear(states.as_ref());
			let mut coder = Coder {
				src: &src,
				references,
				y,
				planes: &mut self.worker.planes,
				step: &uniform,
				bits: &bits,
				max_vmv: self.max_vmv,
				high: self.pps.transform_8x8_mode,
			};
			for mx in 0..width_mbs {
				let around = Around {
					a: mx.checked_sub(1).map(|x| &self.cur_coded[x]),
					b: self.prev_coded.get(mx),
					c: self.prev_coded.get(mx + 1),
					d: mx.checked_sub(1).and_then(|x| self.prev_coded.get(x)),
				};
				if let Some(steps) = &adapted {
					coder.step = match src.lower[y * width_mbs + mx] {
						0 => &uniform,
						n => &steps[usize::from(n - 1)],
					};
				}
				let coded = coder.write(mx, &around, &ctx, &mut self.worker.mb, &mut self.worker.row)?;
				self.cur_coded.push(coded);
			}
			match slice.append(&ctx, &self.worker.row) {
				Ok(Ok(())) => {}
				Ok(Err(Overflow)) => return Err(Stop::Overflow),
				Err(err) => return Err(Stop::Failed(err)),
			}
			if exact {
				states = slice.states();
			}
			let (rows, bits) = (y + 1, slice.bits());
			if over_budget(limit, complexity, rows, bits) {
				return Err(Stop::Over(rows, bits));
			}
			self.fractional[y] = self.cur_coded.iter().filter(|coded| coded.fractional()).count();
			for (addr, coded) in (y * width_mbs..).zip(&self.cur_coded) {
				coded.store(addr, &mut last_qp, &mut pic.motion, &mut self.mbs);
			}
			for (plane, coded) in pic.planes.iter_mut().zip(&self.worker.planes) {
				let samples = coded.height * coded.stride;
				plane.data[(PAD + y * coded.height) * plane.stride..][..samples]
					.copy_from_slice(&coded.data[PAD * coded.stride..][..samples]);
			}
			deblock::row(&mut pic.planes, &pic.motion, &self.mbs, &params, y);
			std::mem::swap(&mut self.prev_coded, &mut self.cur_coded);
		}
		if idr {
			self.sps.write(3, out)?;
			self.pps.write(3, out)?;
		}
		nal(header, &slice.finish(width_mbs * height_mbs)?, out)?;
		Ok(())
	}

	/// Multi-threaded attempt on the persistent worker pool with decoupled non-blocking CABAC and
	/// deblock ordered drains.
	#[cfg(not(target_arch = "wasm32"))]
	#[expect(clippy::too_many_arguments, reason = "a picture's parameters, and how to attempt it")]
	fn attempt_parallel(
		&mut self,
		idr: bool,
		frame_num: u32,
		qp: u8,
		order: &[usize],
		modification: Option<&[Modification]>,
		marking: &Marking,
		limit: f64,
		complexity: &[u64],
		out: &mut Vec<u8>,
	) -> Result<(), Stop> {
		struct CabacState {
			slice: Slice,
			broke: Option<Stop>,
		}

		struct DeblockState {
			pic: Picture,
			mbs: Mbs,
			fractional: Vec<usize>,
			last_qp: u8,
		}

		enum DeblockSlot {
			Ready([Plane; 3]),
			Failed([Plane; 3]),
		}

		struct AttemptTask {
			source: Arc<OwnedSource>,
			references: Vec<Arc<Reference>>,
			grid: Arc<Grid<Coded>>,
			width_mbs: usize,
			idr: bool,
			ctx: Context,
			params: [SliceParams; 1],
			attempt: Vec<AttemptParams>,
			max_vmv: i32,
			high: bool,
			limit: f64,
			complexity: Vec<u64>,
			claimed: AtomicUsize,
			stop: AtomicBool,
			cabac_queue: OrderedQueue<(Row, Result<(), Error>), Row>,
			cabac_state: Mutex<CabacState>,
			deblock_queue: OrderedQueue<DeblockSlot, [Plane; 3]>,
			deblock_state: Mutex<DeblockState>,
		}

		impl Task<Mb> for AttemptTask {
			fn run(&self, mb: &mut Mb) {
				if !self.idr {
					for reference in &self.references {
						if let Err(err) = reference.halves.fill(&reference.picture.planes[0], &self.stop) {
							let mut st = self.cabac_state.lock().unwrap_or_else(PoisonError::into_inner);
							if st.broke.is_none() {
								st.broke = Some(Stop::Failed(err));
							}
							drop(st);
							self.abort();
							return;
						}
					}
				}
				let mut ordered;
				let refs: &[&Reference] = if let Some(first) = self.references.first() {
					ordered = [&**first; 16];
					for (slot, reference) in ordered.iter_mut().zip(&self.references) {
						*slot = reference;
					}
					&ordered[..self.references.len()]
				} else {
					&[]
				};
				let view = self.source.as_view();
				let attempt = &self.attempt[0];
				loop {
					let Some(mut row_buf) = self.cabac_queue.acquire(&self.stop) else {
						return;
					};
					let Some(mut planes) = self.deblock_queue.acquire(&self.stop) else {
						self.cabac_queue.release(row_buf);
						return;
					};
					let y = self.claimed.fetch_add(1, Ordering::Relaxed);
					let Some(mut row) = self.grid.row(y, &self.stop) else {
						self.cabac_queue.release(row_buf);
						self.deblock_queue.release(planes);
						return;
					};
					row_buf.clear(attempt.init_states.as_ref());
					let mut coder = Coder {
						src: &view,
						references: refs,
						y,
						planes: &mut planes,
						step: &attempt.uniform,
						bits: &attempt.bits,
						max_vmv: self.max_vmv,
						high: self.high,
					};
					let mut coded = Some(Ok(()));
					for mx in 0..self.width_mbs {
						let Some(around) = row.around() else {
							coded = None;
							break;
						};
						if let Some(steps) = &attempt.adapted {
							coder.step = match self.source.lower[y * self.width_mbs + mx] {
								0 => &attempt.uniform,
								n => &steps[usize::from(n - 1)],
							};
						}
						match coder.write(mx, &around, &self.ctx, mb, &mut row_buf) {
							Ok(mb_coded) => row.push(mb_coded),
							Err(err) => {
								coded = Some(Err(err));
								break;
							}
						}
					}
					drop(row);
					let Some(result) = coded else {
						self.cabac_queue.release(row_buf);
						self.deblock_queue.release(planes);
						return;
					};
					let deblock_slot = if result.is_ok() {
						DeblockSlot::Ready(planes)
					} else {
						DeblockSlot::Failed(planes)
					};
					// Publish to deblock first so another thread can deblock this row while this
					// thread drains CABAC, then opportunistically drain deblock as well.
					self.deblock_queue.submit(y, deblock_slot);
					self.cabac_queue
						.submit_and_drain(y, (row_buf, result), &self.stop, |dy, (row_buf, coded)| {
							let mut st = self.cabac_state.lock().unwrap_or_else(PoisonError::into_inner);
							match coded.and_then(|()| st.slice.append(&self.ctx, &row_buf)) {
								Ok(Ok(())) => {
									let (rows, bits) = (dy + 1, st.slice.bits());
									if over_budget(self.limit, &self.complexity, rows, bits) {
										st.broke = Some(Stop::Over(rows, bits));
										drop(st);
										self.abort();
										return (Some(row_buf), false);
									}
									(Some(row_buf), true)
								}
								Ok(Err(Overflow)) => {
									st.broke = Some(Stop::Overflow);
									drop(st);
									self.abort();
									(Some(row_buf), false)
								}
								Err(err) => {
									st.broke = Some(Stop::Failed(err));
									drop(st);
									self.abort();
									(Some(row_buf), false)
								}
							}
						});
					self.deblock_queue.try_drain(&self.stop, |dy, slot| {
						let planes = match slot {
							DeblockSlot::Ready(planes) => planes,
							DeblockSlot::Failed(planes) => return (Some(planes), false),
						};
						let mut st = self.deblock_state.lock().unwrap_or_else(PoisonError::into_inner);
						let DeblockState {
							pic,
							mbs,
							fractional,
							last_qp,
						} = &mut *st;
						fractional[dy] = self.grid.row_done(dy).filter(|coded| coded.fractional()).count();
						for (addr, coded) in (dy * self.width_mbs..).zip(self.grid.row_done(dy)) {
							coded.store(addr, last_qp, &mut pic.motion, mbs);
						}
						for (plane, coded) in pic.planes.iter_mut().zip(&planes) {
							let samples = coded.height * coded.stride;
							plane.data[(PAD + dy * coded.height) * plane.stride..][..samples]
								.copy_from_slice(&coded.data[PAD * coded.stride..][..samples]);
						}
						// Recycle planes immediately before deblocking so waiting workers don't stall.
						self.deblock_queue.release(planes);
						deblock::row(&mut pic.planes, &pic.motion, mbs, &self.params, dy);
						(None, true)
					});
				}
			}

			fn abort(&self) {
				self.cabac_queue.abort(&self.stop);
				self.deblock_queue.abort(&self.stop);
			}
		}

		let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
		let (rendered, lower_empty) = {
			let source = &self.pool.as_ref().expect("initialized pool").source;
			(source.rendered, source.lower.is_empty())
		};
		let AttemptSetup {
			header,
			params,
			ctx,
			uniform,
			adapted,
			slice,
			states: init_states,
			bits,
		} = self.prepare_attempt(rendered, lower_empty, idr, frame_num, qp, order, modification, marking)?;
		let mut references = Vec::new();
		references
			.try_reserve_exact(order.len())
			.map_err(|_| Error::OutOfMemory)?;
		for &index in order {
			references.push(Arc::clone(&self.references[index]));
		}
		let mut complexity_copy = Vec::new();
		complexity_copy
			.try_reserve_exact(complexity.len())
			.map_err(|_| Error::OutOfMemory)?;
		complexity_copy.extend_from_slice(complexity);

		// Allocate queue slot vectors before taking `self.pool`, so OOM leaves all owned buffers intact.
		let mut cabac_queue = OrderedQueue::new(height_mbs, Vec::new())?;
		let mut deblock_queue = OrderedQueue::new(height_mbs, Vec::new())?;
		// Take `self.pool` for the duration of the attempt: on normal return it is restored with
		// all buffers intact; on panic unwind it drops cleanly (joining every thread) rather than
		// leaving `self.pool` with depleted buffer lists.
		let mut pool = self.pool.take().expect("initialized pool");
		cabac_queue.load_free(std::mem::take(&mut pool.free_rows));
		deblock_queue.load_free(std::mem::take(&mut pool.free_planes));
		let mut attempt = std::mem::take(&mut pool.params_buf);
		attempt.clear();
		attempt.push(AttemptParams {
			uniform,
			adapted,
			bits,
			init_states,
		});

		let task = Arc::new(AttemptTask {
			source: Arc::clone(&pool.source),
			references,
			grid: Arc::clone(&pool.coded_grid),
			width_mbs,
			idr,
			ctx,
			params,
			attempt,
			max_vmv: self.max_vmv,
			high: self.pps.transform_8x8_mode,
			limit,
			complexity: complexity_copy,
			claimed: AtomicUsize::new(0),
			stop: AtomicBool::new(false),
			cabac_queue,
			cabac_state: Mutex::new(CabacState { slice, broke: None }),
			deblock_queue,
			deblock_state: Mutex::new(DeblockState {
				pic: self.pic.take().expect("working picture"),
				mbs: std::mem::take(&mut self.mbs),
				fractional: std::mem::take(&mut self.fractional),
				last_qp: qp,
			}),
		});
		let task = pool.pool.execute(&mut self.worker.mb, task);
		let mut task = Arc::try_unwrap(task).ok().expect("all workers finished");
		let claimed = task.claimed.load(Ordering::Relaxed);
		let (cabac_next, free_rows) = task.cabac_queue.reclaim(|(row_buf, _)| Some(row_buf));
		let (deblock_next, free_planes) = task.deblock_queue.reclaim(|slot| match slot {
			DeblockSlot::Ready(planes) | DeblockSlot::Failed(planes) => Some(planes),
		});
		let CabacState { slice, broke } = task.cabac_state.into_inner().expect("cabac state");
		let DeblockState {
			pic, mbs, fractional, ..
		} = task.deblock_state.into_inner().expect("deblock state");
		task.attempt.clear();
		pool.params_buf = task.attempt;
		drop(task.source);
		drop(task.references);
		drop(task.grid);

		self.pic = Some(pic);
		self.mbs = mbs;
		self.fractional = fractional;
		pool.free_rows = free_rows;
		pool.free_planes = free_planes;
		Arc::get_mut(&mut pool.coded_grid)
			.expect("sole owner of coded grid")
			.reset(claimed);
		self.pool = Some(pool);

		if let Some(stopped) = broke {
			return Err(stopped);
		}
		debug_assert_eq!(cabac_next, height_mbs, "every row must drain through CABAC");
		debug_assert_eq!(deblock_next, height_mbs, "every row must drain through deblock");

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

	#[cfg(all(test, not(target_arch = "wasm32")))]
	fn pool_live_workers(&self) -> Option<Arc<AtomicUsize>> {
		self.pool.as_ref().map(|pool| pool.pool.live_workers())
	}

	#[cfg(all(test, not(target_arch = "wasm32")))]
	fn try_init_pool_with_spawner(
		&mut self,
		spawn: impl FnMut(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
	) -> Result<(), Error> {
		if self.threads > 1 && self.pool.is_none() {
			let (width_mbs, height_mbs) = (self.sps.width_mbs as usize, self.sps.height_mbs as usize);
			self.pool = Some(EncodePool::new_with_spawner(
				self.threads,
				width_mbs,
				height_mbs,
				self.pps.entropy_coding_mode,
				spawn,
			)?);
		}
		Ok(())
	}
}

/// Whether `rows` rows spending `bits` exceed `limit` once at least half of `complexity` is coded.
fn over_budget(limit: f64, complexity: &[u64], rows: usize, bits: usize) -> bool {
	bits as f64 > limit && !complexity.is_empty() && 2 * complexity[rows - 1] >= complexity[complexity.len() - 1]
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
