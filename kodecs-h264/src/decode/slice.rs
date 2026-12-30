//! Slice data (7.3.4): each macroblock parsed, predicted, and reconstructed into the picture.

mod cabac;
pub(crate) mod inter;

use std::sync::Arc;

use super::cabac::{Engine, State as EngineState};
use super::intra::{self, Edges};
use super::macroblock::{self, Context, Kind, Mb};
use super::mc::{Kernels, PAD, Plane};
use super::picture::Picture;
use super::state::{Mbs, Neighbour};
use super::tables::chroma_qp;
use super::transform::{self, Factors4x4, Factors8x8, Scaling};
use crate::syntax::{BitReader, Error, Level, SliceType, WeightTable};

/// One entry of a reference picture list: the picture and what prediction needs to know of it.
#[derive(Debug, Clone)]
pub struct Ref {
	/// The samples.
	pub pic: Arc<Picture>,
	/// The frame's id, which the deblocking filter compares.
	pub id: u64,
	/// `PicOrderCnt`, for temporal direct and implicit weighted prediction.
	pub poc: i32,
	/// Marked "used for long-term reference".
	pub long_term: bool,
}

/// How inter predictions are weighted (8.4.2.3).
#[derive(Debug, Clone, Copy)]
pub enum Weighting<'a> {
	/// Bi-prediction averages, and single-list prediction copies.
	Default,
	/// The slice header's weights.
	Explicit(&'a WeightTable),
	/// Bi-prediction weighted by picture order distance (`weighted_bipred_idc` 2).
	Implicit,
}

/// What decoding a slice's macroblocks needs.
pub struct Slice<'a> {
	/// The kernel table.
	pub kernels: &'a Kernels,
	/// The picture being decoded.
	pub pic: &'a mut Picture,
	/// The picture's per-macroblock state.
	pub mbs: &'a mut Mbs,
	/// `RefPicList0` and `RefPicList1`, `None` where a list holds no picture.
	pub refs: [&'a [Option<Ref>]; 2],
	/// I, P, or B.
	pub kind: SliceType,
	/// The slice's index into the picture's deblocking parameters.
	pub index: u32,
	/// `first_mb_in_slice`.
	pub first: usize,
	/// `PicHeightInMbs`.
	pub height: usize,
	/// `QPY` of the previous macroblock, which [`decode`](Self::decode) loads from its cursor.
	pub qp: i32,
	/// `constrained_intra_pred_flag`.
	pub constrained: bool,
	/// `chroma_qp_index_offset` and `second_chroma_qp_index_offset`.
	pub chroma_qp_offset: [i32; 2],
	/// `transform_8x8_mode_flag` in the PPS.
	pub transform_8x8: bool,
	/// Whether the SPS uses High profile's longer CAVLC level prefixes.
	pub extended_levels: bool,
	/// The effective scaling lists from the PPS and SPS.
	pub scaling: Scaling<'a>,
	/// The current picture's `PicOrderCnt`.
	pub poc: i32,
	/// `direct_spatial_mv_pred_flag`.
	pub direct_spatial: bool,
	/// `direct_8x8_inference_flag`.
	pub direct_8x8: bool,
	/// The level's motion vector range, from [`mv_range`].
	pub mv_range: [(i32, i32); 2],
	/// How predictions are weighted.
	pub weighting: Weighting<'a>,
	/// `mb_qp_delta` of the previous macroblock in the slice, 0 where it had none, which
	/// [`decode`](Self::decode) loads from its cursor.
	pub last_qp_delta: i32,
	/// CABAC's `Abs(mvd_lX)` of each 4x4 block of the current macroblock, saturated.
	pub mvd_ctx: [[[u8; 2]; 16]; 2],
	/// CABAC's 8x8 blocks of the current macroblock whose `ref_idx_lX` is above 0, by list.
	pub ref_ctx: [u8; 2],
}

/// How far a slice's data has decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
	/// The next macroblock, or whether one follows, needs more of the slice's data.
	More,
	/// The slice's last macroblock is decoded; [`Cursor::finish`] checks what follows it.
	Done,
}

/// Where a slice's decoding stands between pieces of its data.
pub struct Cursor {
	/// The next macroblock's address.
	pub addr: usize,
	/// `QPY` of the last macroblock decoded.
	qp: i32,
	/// `mb_qp_delta` of the last macroblock decoded.
	last_qp_delta: i32,
	entropy: Entropy,
}

#[expect(
	clippy::large_enum_variant,
	reason = "a slice has one cursor, so boxing the engine's state would only add an allocation per slice"
)]
enum Entropy {
	Cavlc(Cavlc),
	Cabac(Cabac),
}

/// Where CAVLC slice data stands: the next syntax element and the bit it starts at.
struct Cavlc {
	/// The RBSP bit the next syntax element starts at.
	pos: usize,
	/// Whether `mb_skip_run` comes next, rather than a macroblock.
	run: bool,
	/// Whether `more_rbsp_data()` decides what comes next.
	check: bool,
	/// The bytes from `pos` on already searched for set bits, and how many those held, so data
	/// arriving a byte at a time is searched once.
	scanned: usize,
	ones: u32,
	/// The stop bit, found once the RBSP is whole.
	stop: Option<usize>,
}

impl Cavlc {
	/// Moves on to the syntax element at bit `pos`.
	fn advance(&mut self, pos: usize, run: bool, check: bool) {
		*self = Self {
			pos,
			run,
			check,
			scanned: pos / 8,
			ones: 0,
			stop: self.stop,
		};
	}

	/// `more_rbsp_data()` (7.2) at `pos`, or `None` until the data so far tells: a set bit after
	/// `pos` that isn't the RBSP's last, its stop bit.
	fn more_data(&mut self, rbsp: &[u8], complete: bool) -> Result<Option<bool>, Error> {
		if complete {
			let stop = self.stop(rbsp)?;
			return match self.pos.cmp(&stop) {
				std::cmp::Ordering::Less => Ok(Some(true)),
				std::cmp::Ordering::Equal => Ok(Some(false)),
				// The last macroblock read past the stop bit.
				std::cmp::Ordering::Greater => Err(Error::Eof),
			};
		}
		Ok(self.ones(rbsp, 2).then_some(true))
	}

	/// Whether the stop bit can still follow the picture's last macroblock, ending at `pos`, or
	/// `None` until the data so far tells: a last macroblock that read the stop bit is damaged,
	/// and its picture must not go out.
	fn stop_follows(&mut self, rbsp: &[u8], complete: bool) -> Result<Option<()>, Error> {
		if complete {
			if self.pos > self.stop(rbsp)? {
				return Err(Error::Eof);
			}
			return Ok(Some(()));
		}
		Ok(self.ones(rbsp, 1).then_some(()))
	}

	/// The RBSP's stop bit, once it is whole.
	fn stop(&mut self, rbsp: &[u8]) -> Result<usize, Error> {
		match self.stop {
			Some(stop) => Ok(stop),
			None => Ok(*self.stop.insert(stop_bit(rbsp)?)),
		}
	}

	/// Whether the data so far holds `want` set bits from `pos` on.
	fn ones(&mut self, rbsp: &[u8], want: u32) -> bool {
		while self.ones < want
			&& let Some(&byte) = rbsp.get(self.scanned)
		{
			let mask = if self.scanned == self.pos / 8 {
				0xff >> (self.pos % 8)
			} else {
				0xff
			};
			self.ones += (byte & mask).count_ones();
			self.scanned += 1;
		}
		self.ones >= want
	}
}

/// Where CABAC slice data stands.
struct Cabac {
	/// The slice header's length in RBSP bits, which `cabac_alignment_one_bit`s follow.
	header_bits: usize,
	/// The column of [`CABAC_INIT`](super::tables::CABAC_INIT) the slice initialises from.
	column: usize,
	/// The engine, once started.
	engine: Option<EngineState>,
	/// Bit count after end_of_slice_flag consumed the engine.
	end: Option<u64>,
}

impl Cursor {
	/// The start of a slice's data, after a header `header_bits` RBSP bits long, at macroblock
	/// `first` with `SliceQPY` `qp`; `cabac_init_idc` for a CABAC slice of `kind`.
	pub fn new(first: usize, qp: i32, header_bits: usize, kind: SliceType, cabac: Option<u8>) -> Self {
		let entropy = match cabac {
			Some(init_idc) => Entropy::Cabac(Cabac {
				header_bits,
				column: if kind == SliceType::I {
					0
				} else {
					1 + usize::from(init_idc)
				},
				engine: None,
				end: None,
			}),
			None => Entropy::Cavlc(Cavlc {
				pos: header_bits,
				run: true,
				check: false,
				scanned: header_bits / 8,
				ones: 0,
				stop: None,
			}),
		};
		Self {
			addr: first,
			qp,
			last_qp_delta: 0,
			entropy,
		}
	}

	/// Checks, once the whole RBSP has arrived and [`Slice::decode`] returned
	/// [`Progress::Done`], that the RBSP's trailing bits follow the slice's last macroblock and
	/// nothing else does.
	pub fn finish(&mut self, rbsp: &[u8]) -> Result<(), Error> {
		match &mut self.entropy {
			Entropy::Cavlc(cavlc) => match cavlc.more_data(rbsp, true)? {
				Some(false) => Ok(()),
				_ => Err(Error::Range),
			},
			Entropy::Cabac(Cabac { end: Some(bits), .. }) => Engine::finish(rbsp, *bits),
			Entropy::Cabac(_) => Err(Error::Eof),
		}
	}
}

/// The position of an RBSP's stop bit, its last set bit.
fn stop_bit(rbsp: &[u8]) -> Result<usize, Error> {
	let last = rbsp.iter().rposition(|&b| b != 0).ok_or(Error::NoStopBit)?;
	Ok(8 * last + 7 - rbsp[last].trailing_zeros() as usize)
}

/// The current macroblock's place, and the macroblocks around it, by address, where available (6.4.9).
#[derive(Debug, Clone, Copy)]
struct Around {
	addr: usize,
	/// Its top-left luma sample.
	origin: (usize, usize),
	a: Option<usize>,
	b: Option<usize>,
	c: Option<usize>,
	d: Option<usize>,
}

/// The current macroblock's motion so far: each 4x4 block's vector by list, raster order, and
/// each 8x8 block's reference index by list, -1 where unused.
#[derive(Debug, Clone, Copy)]
struct Motion {
	mv: [[[i16; 2]; 16]; 2],
	ref_idx: [[i8; 4]; 2],
}

impl Motion {
	fn new() -> Self {
		Self {
			mv: [[[0; 2]; 16]; 2],
			ref_idx: [[-1; 4]; 2],
		}
	}
}

/// Whether every one of `values` is the same.
fn same<T: Copy + PartialEq, const N: usize>(values: &[T; N]) -> bool {
	// Without stopping early, so the compiler vectorizes it.
	values.iter().fold(true, |same, v| same & (*v == values[0]))
}

/// `luma4x4BlkIdx` of the 4x4 block at (`x`, `y`) (6.4.13.1).
pub(super) fn blk_index(x: usize, y: usize) -> usize {
	8 * (y / 2) + 4 * (x / 2) + 2 * (y % 2) + (x % 2)
}

/// [`raster`] of each block index, and, as it only swaps two bits, the block index of each raster one.
const RASTER: [usize; 16] = [0, 1, 4, 5, 2, 3, 6, 7, 8, 9, 12, 13, 10, 11, 14, 15];

/// Sets the partition of `(x, y, w, h)` 4x4 blocks of a macroblock's `grid`, in raster order, to `value`.
#[inline(always)]
fn fill<T: Copy>(grid: &mut [T; 16], (x, y, w, h): (usize, usize, usize, usize), value: T) {
	// A shape at a time: the compiler sets up loops over rows it can't count at length.
	let at = x + 4 * y;
	match (w, h) {
		(4, 4) => *grid = [value; 16],
		(4, _) => grid.as_chunks_mut::<8>().0[at / 8 % 2] = [value; 8],
		(2, _) => {
			let (pairs, _) = grid.as_chunks_mut::<2>();
			pairs[at / 2 % 8] = [value; 2];
			if h > 1 {
				pairs[(at / 2 + 2) % 8] = [value; 2];
			}
			if h > 2 {
				pairs[(at / 2 + 4) % 8] = [value; 2];
				pairs[(at / 2 + 6) % 8] = [value; 2];
			}
		}
		_ => {
			grid[at % 16] = value;
			if h > 1 {
				grid[(at + 4) % 16] = value;
			}
		}
	}
}

/// The 8x8 block holding the 4x4 block at (`x`, `y`).
fn part8(x: usize, y: usize) -> usize {
	x / 2 + 2 * (y / 2)
}

impl Slice<'_> {
	/// Narrows a motion vector, failing one outside the level's range.
	fn check_mv(&self, mv: [i32; 2]) -> Result<[i16; 2], Error> {
		for (v, (min, max)) in mv.into_iter().zip(self.mv_range) {
			if v < min || v > max {
				return Err(Error::Range);
			}
		}
		// Every level's range is within 16 bits.
		Ok(mv.map(|v| v as i16))
	}

	/// Decodes the macroblocks the slice data so far completes, from where `cursor` stands.
	///
	/// `rbsp` is the slice's RBSP as far as it has arrived, and `complete` says whether that is
	/// all of it. Each macroblock is attempted on the bytes there, and committed only once it
	/// decodes without reading past them; otherwise the attempt is undone and the call returns
	/// [`Progress::More`]. So the macroblocks decoded, and any error, are the same however the
	/// RBSP is split.
	pub fn decode(&mut self, rbsp: &[u8], complete: bool, cursor: &mut Cursor) -> Result<Progress, Error> {
		self.qp = cursor.qp;
		self.last_qp_delta = cursor.last_qp_delta;
		self.settle_weighting();
		let result = match &mut cursor.entropy {
			Entropy::Cavlc(cavlc) => self.decode_cavlc(rbsp, complete, &mut cursor.addr, cavlc),
			Entropy::Cabac(cabac) => self.decode_cabac(rbsp, complete, &mut cursor.addr, cabac),
		};
		cursor.qp = self.qp;
		cursor.last_qp_delta = self.last_qp_delta;
		result
	}

	/// CAVLC slice data (7.3.4).
	fn decode_cavlc(
		&mut self,
		rbsp: &[u8],
		complete: bool,
		addr: &mut usize,
		state: &mut Cavlc,
	) -> Result<Progress, Error> {
		let total = self.mbs.width * self.height;
		let inter = self.kind != SliceType::I;
		let mut mb = Mb::new();
		loop {
			// Past the picture's last macroblock, only its stop bit is checked before the picture
			// goes out; whatever follows it is checked once the slice ends.
			if *addr == total {
				return Ok(match state.stop_follows(rbsp, complete)? {
					Some(()) => Progress::Done,
					None => Progress::More,
				});
			}
			if state.check {
				match state.more_data(rbsp, complete)? {
					None => return Ok(Progress::More),
					Some(false) => return Ok(Progress::Done),
					Some(true) => state.check = false,
				}
			}
			let mut r = BitReader::new(rbsp)?;
			r.skip_bits(state.pos)?;
			// Until the slice is whole, a failed read may have run past the data so far, or
			// matched no code against the zeros a peek reads there, so it waits for more.
			if inter && state.run {
				let run = match r.read_ue() {
					Ok(run) => run as usize,
					Err(_) if !complete => return Ok(Progress::More),
					Err(err) => return Err(err),
				};
				if run > total - *addr {
					return Err(Error::Range);
				}
				for _ in 0..run {
					self.skip(&self.around(*addr))?;
					*addr += 1;
				}
				state.advance(r.position(), false, run > 0);
				continue;
			}
			let around = self.around(*addr);
			let ctx = self.context(&around);
			match macroblock::parse(&mut r, &ctx, &mut mb) {
				Ok(()) => {}
				Err(_) if !complete => return Ok(Progress::More),
				Err(err) => return Err(err),
			}
			self.reconstruct(&around, &mb)?;
			*addr += 1;
			state.advance(r.position(), true, true);
		}
	}

	/// CABAC slice data (7.3.4).
	fn decode_cabac(
		&mut self,
		rbsp: &[u8],
		complete: bool,
		addr: &mut usize,
		state: &mut Cabac,
	) -> Result<Progress, Error> {
		let total = self.mbs.width * self.height;
		let mut e = match state.engine.take() {
			Some(saved) => Engine::resume(rbsp, saved),
			None => {
				// cabac_alignment_one_bit, then the 9 bits of codIOffset, which the engine must
				// not start on zeros standing in for bits yet to arrive.
				let at = state.header_bits.div_ceil(8);
				if !complete && rbsp.len() < at + 2 {
					return Ok(Progress::More);
				}
				for bit in state.header_bits..8 * at {
					let byte = rbsp.get(bit / 8).ok_or(Error::Eof)?;
					if byte & (0x80 >> (bit % 8)) == 0 {
						return Err(Error::Range);
					}
				}
				Engine::new(rbsp, at, state.column, self.qp, self.transform_8x8)?
			}
		};
		let mut mb = Mb::new();
		loop {
			if *addr >= total {
				return Err(Error::Range);
			}
			let saved = (!complete).then(|| e.save());
			let attempt = self.attempt_cabac(&mut e, *addr, &mut mb);
			// The engine reads zeros past the data, so an attempt that consumed more bits than
			// have arrived waits for them, as does an I_PCM macroblock's samples.
			let short = e.check_eof().is_err() || matches!(attempt, Err(Error::Eof));
			if short && let Some(saved) = saved {
				state.engine = Some(saved);
				return Ok(Progress::More);
			}
			let (around, skipped, end) = attempt?;
			e.check_eof()?;
			if skipped {
				self.skip(&around)?;
			} else {
				self.reconstruct(&around, &mb)?;
			}
			*addr += 1;
			if end {
				state.end = Some(e.consumed());
				return Ok(Progress::Done);
			}
		}
	}

	/// Parses one CABAC macroblock: `mb_skip_flag`, `macroblock_layer()` unless skipped, and
	/// `end_of_slice_flag`.
	fn attempt_cabac(&mut self, e: &mut Engine, addr: usize, mb: &mut Mb) -> Result<(Around, bool, bool), Error> {
		let around = self.around(addr);
		let skipped = match self.kind {
			SliceType::I => false,
			kind => {
				let offset = if kind == SliceType::B { 24 } else { 11 };
				let inc = [around.a, around.b]
					.into_iter()
					.filter(|n| n.is_some_and(|n| !self.mbs.neighbours[n].skip))
					.count();
				e.skip(offset, inc)
			}
		};
		if !skipped {
			self.parse_cabac(e, &around, mb)?;
		}
		Ok((around, skipped, e.terminate()))
	}

	/// The neighbours of macroblock `addr` within the slice.
	fn around(&self, addr: usize) -> Around {
		let width = self.mbs.width;
		let (x, y, first) = (addr % width, addr / width, self.first);
		let inside = |n: Option<usize>| n.filter(|&n| n >= first);
		Around {
			addr,
			origin: (16 * x, 16 * y),
			a: inside((x > 0).then(|| addr - 1)),
			b: inside(addr.checked_sub(width)),
			c: inside((x + 1 < width).then(|| addr.checked_sub(width - 1)).flatten()),
			d: inside((x > 0).then(|| addr.checked_sub(width + 1)).flatten()),
		}
	}

	/// The neighbours' coefficient counts for CAVLC parsing.
	fn context(&self, around: &Around) -> Context {
		let (left, top) = self.mbs.neighbour_totals(around.a, around.b);
		let refs = |l: usize| self.refs[l].len() as u8;
		Context {
			p: self.kind != SliceType::I,
			b: self.kind == SliceType::B,
			transform_8x8: self.transform_8x8,
			direct_8x8: self.direct_8x8,
			extended_levels: self.extended_levels,
			refs: [refs(0), refs(1)],
			left,
			top,
		}
	}

	/// Whether intra prediction may read macroblock `n` (8.3.1.2 and its kin).
	fn intra_ok(&self, n: Option<usize>) -> bool {
		n.is_some_and(|n| !self.constrained || self.pic.motion.intra[n])
	}

	/// Records what the neighbours, the deblocking filter, and later pictures need of macroblock
	/// `addr`. Inlined, as most of it is constant for a skipped one.
	#[inline(always)]
	fn store(&mut self, addr: usize, mb: &Mb, coded: u32, motion: &Motion) {
		let kind = mb.kind;
		let mbs = &mut *self.mbs;
		mbs.slice[addr] = self.index;
		mbs.transform_8x8[addr] = mb.transform_8x8;
		mbs.qp[addr] = if kind == Kind::Pcm { 0 } else { self.qp as i8 };
		let (mut coded, chroma) = (coded as u16, (coded >> 16) as u8);
		if mb.transform_8x8 {
			// Any nonzero coefficient in an 8x8 transform contributes to bS on all its edges.
			for mask in [0x0033, 0x00cc, 0x3300, 0xcc00] {
				if coded & mask != 0 {
					coded |= mask;
				}
			}
		}
		mbs.coded[addr] = coded;
		let (cbp, chroma_mode, dc_coded) = match kind {
			Kind::Pcm => (0x2f, 0, 7),
			Kind::Skip => (0, 0, 0),
			Kind::INxN | Kind::I16x16(_) => (mb.cbp, mb.chroma_mode, mb.dc_coded),
			_ => (mb.cbp, 0, mb.dc_coded),
		};
		mbs.neighbours[addr] = Neighbour {
			i_nxn: kind == Kind::INxN,
			skip: kind == Kind::Skip,
			direct: kind == Kind::Direct,
			cbp,
			chroma_mode,
			dc_coded,
			chroma,
			ref_ctx: self.ref_ctx,
			total: mb.total,
			mvd: self.mvd_ctx,
		};

		let pic = &mut self.pic.motion;
		pic.intra[addr] = kind.intra();
		pic.mv[addr] = motion.mv;
		pic.ref_idx[addr] = motion.ref_idx;
		let refs = &mut pic.refs[addr];
		for (l, (refs, ref_idx)) in refs.iter_mut().zip(motion.ref_idx).enumerate() {
			let id = |r: i8| {
				if r < 0 {
					return 0;
				}
				self.refs[l]
					.get(r as usize)
					.and_then(Option::as_ref)
					.map_or(0, |r| r.id)
			};
			// One index throughout is the most common.
			*refs = if ref_idx == [ref_idx[0]; 4] {
				[id(ref_idx[0]); 4]
			} else {
				ref_idx.map(id)
			};
		}
		// P_Skip predicts the whole block. B_Skip and direct can derive different
		// motion per block, but often end up uniform too.
		mbs.uniform[addr] = kind == Kind::Inter16x16
			|| (kind == Kind::Skip && self.kind == SliceType::P)
			|| (!kind.intra() && motion.mv.iter().all(same) && refs.iter().all(same));
	}

	/// Decodes a skipped macroblock: `P_Skip` (8.4.1.1) or `B_Skip` (8.4.1.2).
	fn skip(&mut self, around: &Around) -> Result<(), Error> {
		let mut motion = Motion::new();
		if self.kind == SliceType::B {
			let mut spatial = None;
			self.direct(around, &mut motion, 0..4, &mut spatial)?;
			self.predict_direct(around, &motion, [true; 4])?;
		} else {
			let near @ [a, b, _] = self.near(around, &motion, 0, 0, 0, 4);
			let still = Some((0, [0, 0]));
			let mv = if a.is_none() || b.is_none() || a == still || b == still {
				[0, 0]
			} else {
				inter::predictor(near, 0, Shape::Other)
			};
			motion.mv[0] = [mv; 16];
			motion.ref_idx[0] = [0; 4];
			self.predict(around, (0, 0, 4, 4), [0, -1], [mv, [0, 0]])?;
		}
		self.mvd_ctx = [[[0; 2]; 16]; 2];
		self.ref_ctx = [0; 2];
		self.last_qp_delta = 0;
		static SKIP: std::sync::LazyLock<Mb> = std::sync::LazyLock::new(Mb::new);
		self.store(around.addr, &SKIP, 0, &motion);
		Ok(())
	}

	/// Predicts and reconstructs a parsed macroblock.
	fn reconstruct(&mut self, around: &Around, mb: &Mb) -> Result<(), Error> {
		if mb.kind != Kind::Pcm {
			self.qp = (self.qp + mb.qp_delta + 52) % 52;
		}
		self.last_qp_delta = mb.qp_delta;
		let coded = coded(&mb.total);
		let mut motion = Motion::new();
		match mb.kind {
			Kind::Pcm => self.pcm(around, mb),
			Kind::INxN => self.intra_nxn(around, mb, coded)?,
			Kind::I16x16(mode) => self.intra16x16(around, mb, mode, coded)?,
			_ => self.inter(around, mb, coded, &mut motion)?,
		}
		if mb.kind != Kind::Pcm {
			if mb.kind.intra() {
				self.chroma_intra(around, mb.chroma_mode)?;
			}
			self.chroma_residual(around, mb, coded)?;
		}
		self.store(around.addr, mb, coded, &motion);
		Ok(())
	}

	/// Copies an `I_PCM` macroblock's samples into the picture.
	fn pcm(&mut self, around: &Around, mb: &Mb) {
		let (x, y) = around.origin;
		let luma = &mut self.pic.planes[0];
		for row in 0..16 {
			let at = (y + row + PAD) * luma.stride + x + PAD;
			luma.data[at..at + 16].copy_from_slice(&mb.pcm[16 * row..16 * row + 16]);
		}
		for c in 0..2 {
			let plane = &mut self.pic.planes[1 + c];
			for row in 0..8 {
				let at = (y / 2 + row + PAD) * plane.stride + x / 2 + PAD;
				let src = 256 + 64 * c + 8 * row;
				plane.data[at..at + 8].copy_from_slice(&mb.pcm[src..src + 8]);
			}
		}
	}

	/// An `I_NxN` macroblock: each block's mode, prediction, and residual in turn (8.3.1–2).
	fn intra_nxn(&mut self, around: &Around, mb: &Mb, coded: u32) -> Result<(), Error> {
		let (x0, y0) = around.origin;
		let step = if mb.transform_8x8 { 2 } else { 1 };
		let group = step * step;
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| self.intra_ok(n));
		let list = self.scaling.list4(true, 0);
		let factors = (!mb.transform_8x8).then(|| Factors4x4::new(list, self.qp));
		let factors8x8 = mb
			.transform_8x8
			.then(|| Factors8x8::new(self.scaling.list8(true), self.qp));
		// The modes in rows of five that start left of the macroblock, from the row above it on.
		let mut modes = [-1i8; 25];
		let (left, top) = (self.modes_of(around.a), self.modes_of(around.b));
		for i in 0..4 {
			modes[5 * i + 5] = left[4 * i + 3];
			modes[i + 1] = top[12 + i];
		}
		for (blk, &rem) in mb.rem_modes[..16 / group].iter().enumerate() {
			let at = RASTER[blk * group];
			let (x, y) = (at % 4, at / 4);
			let place = 5 * y + x + 6;
			// Either neighbour can force DC (8.3.1.1).
			let predicted = match modes[place - 1].min(modes[place - 5]) {
				-1 => 2,
				mode => mode,
			};
			let mode = if rem < 0 {
				predicted
			} else {
				rem + i8::from(rem >= predicted)
			};
			// Replicate an 8x8 mode so either block size can read any adjacent position.
			modes[place] = mode;
			if mb.transform_8x8 {
				modes[place + 1] = mode;
				modes[place + 5] = mode;
				modes[place + 6] = mode;
			}

			let edges = Edges::block(blk * group, step, neighbours);
			let plane = &mut self.pic.planes[0];
			let (x, y, mode) = (x0 + 4 * x, y0 + 4 * y, mode as u8);
			if let Some(factors) = &factors8x8 {
				intra::pred8x8(plane, x, y, mode, edges)?;
				if mb.cbp & (1 << blk) != 0 {
					add8x8(plane, (x, y), factors, mb, blk)?;
				}
			} else if let Some(factors) = &factors {
				intra::pred4x4(plane, x, y, mode, edges)?;
				if coded & (1 << at) != 0 {
					let stride = plane.stride;
					factors.add(&mb.luma[blk], None, samples(plane, (x, y)), stride)?;
				}
			}
		}
		self.mbs.modes[around.addr] = std::array::from_fn(|at| modes[at + at / 4 + 6] as u8);
		Ok(())
	}

	/// The intra modes of neighbour `n`'s blocks, in raster order, as its neighbours predict from them
	/// (8.3.1.1): -1 where it forces DC, unavailable or inter under constrained intra prediction, and 2
	/// where it is not `I_NxN`.
	fn modes_of(&self, n: Option<usize>) -> [i8; 16] {
		match n {
			Some(n) if self.mbs.neighbours[n].i_nxn => self.mbs.modes[n].map(|mode| mode as i8),
			n if self.intra_ok(n) || (n.is_some() && !self.constrained) => [2; 16],
			_ => [-1; 16],
		}
	}

	/// An Intra 16x16 macroblock (8.3.3, 8.5.10).
	fn intra16x16(&mut self, around: &Around, mb: &Mb, mode: u8, coded: u32) -> Result<(), Error> {
		let (x0, y0) = around.origin;
		let edges = Edges {
			left: self.intra_ok(around.a),
			top: self.intra_ok(around.b),
			top_left: self.intra_ok(around.d),
			top_right: false,
		};
		let plane = &mut self.pic.planes[0];
		intra::pred16x16(plane, x0, y0, mode, edges)?;
		let mut dc = [0; 16];
		let weights = self.scaling.list4(true, 0);
		transform::luma_dc(&mb.dc, self.qp, weights[0], &mut dc)?;
		let stride = plane.stride;
		let dst = samples(plane, (x0, y0));
		if coded as u16 == 0 {
			for (y, dc) in dc.as_chunks::<4>().0.iter().enumerate() {
				transform::add_dc(dc, &mut dst[4 * y * stride..], stride);
			}
			return Ok(());
		}
		let factors = Factors4x4::new(weights, self.qp);
		for (at, dc) in dc.into_iter().enumerate() {
			let ac = (coded & (1 << at) != 0).then_some(&mb.luma[RASTER[at]]);
			add_apart(&mut dst[4 * (at / 4 * stride + at % 4)..], stride, &factors, dc, ac)?;
		}
		Ok(())
	}

	/// Intra chroma prediction (8.3.4).
	fn chroma_intra(&mut self, around: &Around, mode: u8) -> Result<(), Error> {
		let (x0, y0) = around.origin;
		let edges = Edges {
			left: self.intra_ok(around.a),
			top: self.intra_ok(around.b),
			top_left: self.intra_ok(around.d),
			top_right: false,
		};
		for c in 1..3 {
			intra::pred_chroma(&mut self.pic.planes[c], x0 / 2, y0 / 2, mode, edges)?;
		}
		Ok(())
	}

	/// Both chroma residuals (8.5.11).
	fn chroma_residual(&mut self, around: &Around, mb: &Mb, coded: u32) -> Result<(), Error> {
		if mb.cbp >> 4 == 0 {
			return Ok(());
		}
		let (x0, y0) = around.origin;
		for (c, plane) in self.pic.planes[1..].iter_mut().enumerate() {
			let qpc = chroma_qp((self.qp + self.chroma_qp_offset[c]).clamp(0, 51));
			let weights = self.scaling.list4(mb.kind.intra(), c + 1);
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc, weights[0])?;
			let coded = coded >> (16 + 4 * c) & 15;
			let stride = plane.stride;
			let dst = samples(plane, (x0 / 2, y0 / 2));
			if coded == 0 {
				let [a, b, c, d] = dc;
				transform::add_dc(&[a, b], dst, stride);
				transform::add_dc(&[c, d], &mut dst[4 * stride..], stride);
				continue;
			}
			let factors = Factors4x4::new(weights, qpc);
			for (blk, dc) in dc.into_iter().enumerate() {
				let ac = (coded & (1 << blk) != 0).then_some(&mb.chroma_ac[c][blk]);
				add_apart(&mut dst[4 * (blk / 2 * stride + blk % 2)..], stride, &factors, dc, ac)?;
			}
		}
		Ok(())
	}

	/// The luma residual of an inter macroblock.
	fn inter_residual(&mut self, around: &Around, mb: &Mb, coded: u32) -> Result<(), Error> {
		if mb.cbp & 15 == 0 {
			return Ok(());
		}
		let (x0, y0) = around.origin;
		let plane = &mut self.pic.planes[0];
		if mb.transform_8x8 {
			let factors = Factors8x8::new(self.scaling.list8(false), self.qp);
			for blk in (0..4).filter(|blk| mb.cbp & (1 << blk) != 0) {
				add8x8(plane, (x0 + 8 * (blk % 2), y0 + 8 * (blk / 2)), &factors, mb, blk)?;
			}
			return Ok(());
		}
		let factors = Factors4x4::new(self.scaling.list4(false, 0), self.qp);
		let stride = plane.stride;
		let dst = samples(plane, (x0, y0));
		let mut left = coded as u16;
		while left != 0 {
			let at = left.trailing_zeros() as usize % 16;
			left &= left - 1;
			factors.add(
				&mb.luma[RASTER[at]],
				None,
				&mut dst[4 * (at / 4 * stride + at % 4)..],
				stride,
			)?;
		}
		Ok(())
	}
}

/// How a partition's predictor prefers one neighbour (8.4.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
	/// Partition 0 or 1 of a 16x8 macroblock.
	Wide(usize),
	/// Partition 0 or 1 of an 8x16 macroblock.
	Tall(usize),
	/// Any other.
	Other,
}

/// The motion vector range of a level, horizontal then vertical, in quarter samples (Table A-1,
/// A.3.1): [-8192, 8191.75] luma samples on both axes at levels 6 and up. Below, horizontal
/// [-2048, 2047.75] and vertical [-512, 511.75], the vertical range of levels 3.1 and up, which
/// lower levels narrow but the decoder doesn't hold them to.
pub fn mv_range(level: Level) -> [(i32, i32); 2] {
	match level {
		Level::L6 | Level::L6_1 | Level::L6_2 => [(-32768, 32767); 2],
		_ => [(-8192, 8191), (-2048, 2047)],
	}
}

/// The 4x4 blocks holding coefficients, a bit each, from their counts in [`Mb::total`]'s order.
fn coded(total: &[u8; 24]) -> u32 {
	total
		.as_chunks::<8>()
		.0
		.iter()
		.enumerate()
		.fold(0, |coded, (i, counts)| {
			// No count passes 16, so a nonzero one, and nothing else, carries into its byte's top bit.
			// The product gathers those eight bits at the top.
			let some = (u64::from_le_bytes(*counts) + 0x7f7f_7f7f_7f7f_7f7f) & 0x8080_8080_8080_8080;
			coded | (((some >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56) as u32) << (8 * i)
		})
}

/// `plane`'s samples from (`x`, `y`) on.
fn samples(plane: &mut Plane, (x, y): (usize, usize)) -> &mut [u8] {
	let at = (y + PAD) * plane.stride + x + PAD;
	&mut plane.data[at..]
}

/// Adds the residual of luma 8x8 block `blk` of `mb` to the prediction at `at` of `plane`.
fn add8x8(plane: &mut Plane, at: (usize, usize), factors: &Factors8x8, mb: &Mb, blk: usize) -> Result<(), Error> {
	let levels = mb.luma.as_chunks::<4>().0[blk].as_flattened();
	let levels = levels.first_chunk().expect("64 levels");
	let stride = plane.stride;
	factors.add(levels, samples(plane, at), stride)
}

/// Adds the residual of a 4x4 block whose DC coefficient `dc` was coded and scaled apart, with its AC
/// levels, if coded, to the prediction in `dst`.
fn add_apart(
	dst: &mut [u8],
	stride: usize,
	factors: &Factors4x4,
	dc: i32,
	ac: Option<&[i32; 16]>,
) -> Result<(), Error> {
	if let Some(levels) = ac {
		return factors.add(levels, Some(dc), dst, stride);
	}
	transform::add_dc(&[dc], dst, stride);
	Ok(())
}
