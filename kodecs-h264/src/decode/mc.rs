//! Luma motion compensation (8.4.2.2.1): the call site Verus proves meets the kernels' memory
//! contract for every motion vector, including ones pointing far outside the picture.

#[cfg(all(any(test, fuzzing), not(verus_keep_ghost)))]
pub mod fuzz;
pub mod kernels;
#[cfg(any(
	all(target_arch = "aarch64", target_feature = "neon"),
	all(target_arch = "x86_64", target_feature = "sse2")
))]
pub(super) mod simd;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Samples of padding around a [`Plane`], replicating its edges: blocks whose filter footprint
/// stays inside it read the plane directly, and the rest go through edge emulation.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const PAD: usize = 32;

/// The widest picture any level allows, in samples: 16 * 1055 (see `Sps::lemma_dpb_bounded`).
#[cfg(verus_keep_ghost)]
#[verus_verify]
pub const MAX_DIM: usize = 16880;

/// Which motion compensation kernels a `Kernels` table, and so a decoder, runs.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Set {
	/// The scalar twins alone, written from the spec's equations.
	#[cfg_attr(
		not(any(test, fuzzing, feature = "internals")),
		expect(dead_code, reason = "only tests, fuzzing, and benchmarks choose them")
	)]
	Scalar,
	/// Portable Rust the compiler vectorizes, for every width.
	Portable,
	/// `core::arch` intrinsics of the vectors every target of its kind has, SSE2 or NEON, for every
	/// width, but [`Set::Portable`]'s chroma with SSE2.
	Baseline,
	/// `core::arch` AVX2 intrinsics.
	Intrinsics,
	/// Hand-written AVX2 assembly.
	Asm,
}

/// A luma kernel of one width, filter, and [`Write`]: `(dst, dst_stride, src, src_stride, h)`, with
/// `src` at the block's top-left integer sample G, under the memory contract [`kernels`] states.
pub type Luma = unsafe fn(*mut u8, usize, *const u8, usize, usize);

/// A set's luma kernels, by width (4, 8, or 16), [`Filter`], and [`Write`].
pub type Table = [[[Luma; 2]; 4]; 3];

/// The kernels this CPU runs, chosen once. The AVX2 sets run [`Set::Baseline`]'s where a block is
/// narrower than 16.
// Opaque to Verus, which has no function pointer types: the proofs reach the kernels only
// through `filter` and `blend`, whose contracts they state.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verifier::external_derive(Debug))]
#[derive(Debug)]
pub struct Kernels {
	set: Set,
	luma: Table,
}

/// Which samples a kernel computes (Table 8-12's G, b, h, and j).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
	/// The integer samples G.
	Copy,
	/// The horizontal half samples b.
	H,
	/// The vertical half samples h.
	V,
	/// The center half samples j.
	Hv,
}

/// What a kernel does with the samples it computes.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
	/// Stores them.
	Put,
	/// Averages them, rounding up, with those already there.
	Average,
}

/// A luma block of the current picture, in samples.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy)]
pub struct Block {
	/// Its left edge.
	pub x: usize,
	/// Its top edge.
	pub y: usize,
	/// Its width: 4, 8, or 16.
	pub w: usize,
	/// Its height: 4, 8, or 16.
	pub h: usize,
}

/// A reference picture's plane, padded by [`PAD`] samples of its replicated edges.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone)]
pub struct Plane {
	/// The samples, `stride` per row, `height + 2 * PAD` rows.
	pub data: Vec<u8>,
	/// The picture's width in samples.
	pub width: usize,
	/// The picture's height in samples.
	pub height: usize,
	/// `width + 2 * PAD`.
	pub stride: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

/// The memory contract every kernel relies on: with `origin` the top-left of the filter's
/// footprint (two rows above and two columns left of the block), the `h + 5` rows of `w + 5`
/// samples from it are inside `src`, and the `h` rows of `w` from `dst` inside `dst`.
pub open spec fn contract(dst_len: nat, dst_stride: nat, src_len: nat, origin: nat, src_stride: nat, w: nat, h: nat) -> bool {
	&&& w == 4 || w == 8 || w == 16
	&&& 1 <= h <= 16
	&&& dst_stride >= w
	&&& origin + (h + 4) * src_stride + w + 5 <= src_len
	&&& (h - 1) * dst_stride + w <= dst_len
}

impl Block {
	/// What every [`Block`] of a picture is.
	pub open spec fn wf(&self) -> bool {
		&&& self.w == 4 || self.w == 8 || self.w == 16
		&&& self.h == 4 || self.h == 8 || self.h == 16
		&&& self.x <= MAX_DIM
		&&& self.y <= MAX_DIM
	}
}

impl Plane {
	/// The layout every [`Plane`] keeps.
	pub open spec fn wf(&self) -> bool {
		&&& 1 <= self.width <= MAX_DIM
		&&& 1 <= self.height <= MAX_DIM
		&&& self.stride == self.width + 2 * PAD
		&&& self.data.len() == self.stride * (self.height + 2 * PAD)
	}
}

} // verus!

/// Runs one kernel over a block, whose memory contract its precondition states: with [`blend`], the
/// only calls into the `unsafe` kernels.
///
/// # Safety
/// The precondition, which Verus proves [`apply`] meets and nothing here checks.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		contract(old(dst).len() as nat, dst_stride as nat, src.len() as nat, origin as nat, src_stride as nat, w as nat, h as nat),
	ensures
		final(dst).len() == old(dst).len(),
))]
#[inline(always)]
#[expect(
	clippy::too_many_arguments,
	reason = "the kernels' memory contract, spelled out for the proof"
)]
unsafe fn filter(
	kernels: &Kernels,
	kind: Filter,
	write: Write,
	dst: &mut [u8],
	dst_stride: usize,
	src: &[u8],
	origin: usize,
	src_stride: usize,
	w: usize,
	h: usize,
) {
	debug_assert!(within(dst.len(), dst_stride, src.len(), origin, src_stride, [w, h], 5));
	// The block's G, two rows and two columns into the footprint. From the whole slice, not
	// `src[g..]`: the kernels read rows and columns before G.
	let g = origin + 2 * src_stride + 2;
	// SAFETY: the precondition is the kernels' memory contract and puts `g` inside `src`, and
	// `Kernels::new` fills the table only with kernels this CPU runs.
	unsafe { kernels.kernel(kind, write, w)(dst.as_mut_ptr(), dst_stride, src.as_ptr().add(g), src_stride, h) }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Plane {
	/// A zeroed `width` by `height` plane.
	// Trusted: `vec!` sizes it exactly, which Verus's model of `vec!` cannot see.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(p =>
		requires
			1 <= width <= MAX_DIM,
			1 <= height <= MAX_DIM,
		ensures
			p.wf(),
	))]
	pub fn new(width: usize, height: usize) -> Plane {
		let stride = width + 2 * PAD;
		let rows = height + 2 * PAD;
		Plane {
			data: vec![0; stride * rows],
			width,
			height,
			stride,
		}
	}

	/// Fills the padding by replicating the picture's edge samples, as a reference picture's
	/// out-of-picture samples read (8-228, 8-229).
	#[cfg_attr(verus_keep_ghost, verus_spec(
		requires
			old(self).wf(),
		ensures
			final(self).wf(),
			final(self).width == old(self).width,
			final(self).height == old(self).height,
	))]
	pub fn extend(&mut self) {
		let stride = self.stride;
		let mut row: usize = PAD;
		// Each picture row's side padding, from its first and last samples.
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				self.width == old(self).width,
				self.height == old(self).height,
				stride == self.stride,
				PAD <= row <= PAD + self.height,
			decreases PAD + self.height - row,
		))]
		while row < PAD + self.height {
			proof! {
				assert((row + 1) * stride <= self.data.len()) by (nonlinear_arith)
					requires
						row < self.height + 2 * PAD,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
				assert((row + 1) * stride == row * stride + stride) by (nonlinear_arith);
			}
			let at = row * stride;
			let left = self.data[at + PAD];
			let right = self.data[at + PAD + self.width - 1];
			fill(&mut self.data, at, PAD, left);
			fill(&mut self.data, at + PAD + self.width, PAD, right);
			row += 1;
		}
		// The rows above and below repeat the first and last padded rows whole.
		proof! {
			assert((PAD + self.height - 1) * stride <= self.data.len()) by (nonlinear_arith)
				requires
					self.height >= 1,
					self.data.len() == stride * (self.height + 2 * PAD),
			;
		}
		let first = PAD * stride;
		let last = (PAD + self.height - 1) * stride;
		let mut k: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				self.wf(),
				self.width == old(self).width,
				self.height == old(self).height,
				stride == self.stride,
				first == PAD * stride,
				last == (PAD + self.height - 1) * stride,
				k <= PAD,
			decreases PAD - k,
		))]
		while k < PAD {
			proof! {
				assert((PAD + self.height + k + 1) * stride <= self.data.len()) by (nonlinear_arith)
					requires
						k < PAD,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
				assert((PAD + self.height + k) * stride + stride == (PAD + self.height + k + 1) * stride)
					by (nonlinear_arith);
				assert(k * stride + stride <= first) by (nonlinear_arith)
					requires
						k < PAD,
						first == PAD * stride,
				;
				assert(last + stride <= self.data.len()) by (nonlinear_arith)
					requires
						self.height >= 1,
						last == (PAD + self.height - 1) * stride,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
				assert(first + stride <= self.data.len()) by (nonlinear_arith)
					requires
						self.height >= 1,
						first == PAD * stride,
						self.data.len() == stride * (self.height + 2 * PAD),
				;
			}
			copy_row(&mut self.data, first, k * stride, stride);
			copy_row(&mut self.data, last, (PAD + self.height + k) * stride, stride);
			k += 1;
		}
	}
}

/// Sets `len` bytes from `at` to `v`.
// Trusted: a safe slice fill, opaque to Verus, which can't change the vector's length.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		at + len <= old(data).len(),
	ensures
		final(data).len() == old(data).len(),
))]
#[expect(clippy::ptr_arg, reason = "Verus states the vector's length, not a slice's")]
fn fill(data: &mut Vec<u8>, at: usize, len: usize, v: u8) {
	data[at..at + len].fill(v);
}

/// Copies `len` bytes from `from` to `to`.
// Trusted: a safe `copy_within`, opaque to Verus, which can't change the vector's length.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		from + len <= old(data).len(),
		to + len <= old(data).len(),
	ensures
		final(data).len() == old(data).len(),
))]
#[expect(clippy::ptr_arg, reason = "Verus states the vector's length, not a slice's")]
fn copy_row(data: &mut Vec<u8>, from: usize, to: usize, len: usize) {
	data.copy_within(from..from + len, to);
}

/// The footprint every prediction reads, one wider and taller than a kernel's for the quarter
/// samples that average with a neighbor's half sample: `(w + 6)` by `(h + 6)`, at most 22.
#[cfg_attr(verus_keep_ghost, verus_verify)]
const SCRATCH_STRIDE: usize = 22;

/// Predicts a `w` by `h` luma block at (`x`, `y`) in the current picture, displaced by the
/// quarter-sample motion vector (`mvx`, `mvy`), into `dst` with rows `dst_stride` apart.
#[cfg(feature = "encode")]
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
pub fn predict(
	kernels: &Kernels,
	dst: &mut [u8],
	dst_stride: usize,
	plane: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mvx: i32,
	mvy: i32,
) {
	interpolate(
		kernels,
		Write::Put,
		dst,
		dst_stride,
		plane,
		Block { x, y, w, h },
		[mvx, mvy],
	);
}

/// Predicts the luma of `block`, displaced by the quarter-sample motion vector `mv`, into `dst` with
/// rows `dst_stride` apart. Returns whether everything it read lay within `plane`'s padding.
///
/// # Panics
///
/// When the block or its footprint falls outside the supplied slices, or a stride exceeds
/// `u32::MAX`. The encoder and decoder call this from outside Verus.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		plane.wf(),
		block.wf(),
		block.w <= dst_stride <= u32::MAX,
		(block.h - 1) * dst_stride + block.w <= old(dst).len(),
	ensures
		final(dst).len() == old(dst).len(),
))]
#[inline(always)]
pub fn interpolate(
	kernels: &Kernels,
	write: Write,
	dst: &mut [u8],
	dst_stride: usize,
	plane: &Plane,
	block: Block,
	mv: [i32; 2],
) -> bool {
	let Block { x, y, w, h } = block;
	let (dx, fx) = split(mv[0]);
	let (dy, fy) = split(mv[1]);
	// The footprint's top-left, two samples above and left of the block.
	let x0 = x as i64 + dx - 2;
	let y0 = y as i64 + dy - 2;
	let plan = plan(fx, fy);
	let pad = PAD as i64;
	let inside = x0 >= -pad
		&& y0 >= -pad
		&& x0 + w as i64 + 6 <= plane.width as i64 + pad
		&& y0 + h as i64 + 6 <= plane.height as i64 + pad;
	let ok = if inside {
		let ox = (x0 + pad) as usize;
		let oy = (y0 + pad) as usize;
		proof! {
			assert(oy * plane.stride + ox + (h + 5) * plane.stride + w + 6 <= plane.data.len())
				by (nonlinear_arith)
				requires
					ox + w + 6 <= plane.stride,
					oy + h + 6 <= plane.height + 2 * PAD,
					plane.data.len() == plane.stride * (plane.height + 2 * PAD),
			;
		}
		apply(
			kernels,
			write,
			dst,
			dst_stride,
			plane.data.as_slice(),
			oy * plane.stride + ox,
			plane.stride,
			w,
			h,
			plan,
		)
	} else {
		outside(kernels, write, dst, dst_stride, plane, x0, y0, w, h, plan)
	};
	assert!(ok, "a block outside its planes");
	inside
}

/// Runs a plan's kernels over the footprint at (`x0`, `y0`), which leaves `plane`'s padding.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
	requires
		plane.wf(),
		-0x4000_0000 <= x0 <= 0x4000_0000,
		-0x4000_0000 <= y0 <= 0x4000_0000,
		w == 4 || w == 8 || w == 16,
		h == 4 || h == 8 || h == 16,
		w <= dst_stride <= u32::MAX,
		(h - 1) * dst_stride + w <= old(dst).len(),
		plan.wf(),
	ensures
		ok,
		final(dst).len() == old(dst).len(),
))]
#[cold]
#[expect(clippy::too_many_arguments, reason = "a block's geometry")]
fn outside(
	kernels: &Kernels,
	write: Write,
	dst: &mut [u8],
	dst_stride: usize,
	plane: &Plane,
	x0: i64,
	y0: i64,
	w: usize,
	h: usize,
	plan: Plan,
) -> bool {
	let mut scratch = [0u8; SCRATCH_STRIDE * SCRATCH_STRIDE];
	emulate(&mut scratch, plane, x0, y0, w + 6, h + 6);
	proof! {
		assert((h + 5) * SCRATCH_STRIDE + w + 6 <= SCRATCH_STRIDE * SCRATCH_STRIDE) by (nonlinear_arith)
			requires
				h <= 16,
				w <= 16,
		;
	}
	apply(kernels, write, dst, dst_stride, &scratch, 0, SCRATCH_STRIDE, w, h, plan)
}

/// Splits a quarter-sample vector component into its integer part, floored, and its fraction.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	ensures
		-0x2000_0000 <= r.0 < 0x2000_0000,
		r.1 < 4,
))]
fn split(v: i32) -> (i64, u8) {
	// Shifted to be non-negative, where division floors.
	let biased = v as i64 + 0x8000_0000;
	(biased / 4 - 0x2000_0000, (biased % 4) as u8)
}

/// The kernels a fractional position needs (8-10 to 8-21, Table 8-12): one, or two whose outputs
/// average.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
struct Plan {
	first: Filter,
	/// How far right and down of the block the first filters.
	dx: usize,
	dy: usize,
	second: Option<Filter>,
	/// How far right of the block the second filters.
	dx2: usize,
}

#[cfg(verus_keep_ghost)]
verus! {

impl Plan {
	/// Both kernels stay within the footprint one wider and taller than theirs.
	pub closed spec fn wf(&self) -> bool {
		self.dx <= 1 && self.dy <= 1 && self.dx2 <= 1
	}
}

} // verus!

/// Each fractional position's kernels, by `4 * fy + fx`. A table, as positions branch unpredictably.
#[cfg_attr(verus_keep_ghost, verus_verify)]
const PLANS: [(Filter, Option<Filter>); 16] = [
	(Filter::Copy, None),
	(Filter::Copy, Some(Filter::H)),
	(Filter::H, None),
	(Filter::Copy, Some(Filter::H)),
	(Filter::Copy, Some(Filter::V)),
	(Filter::H, Some(Filter::V)),
	(Filter::H, Some(Filter::Hv)),
	(Filter::H, Some(Filter::V)),
	(Filter::V, None),
	(Filter::V, Some(Filter::Hv)),
	(Filter::Hv, None),
	(Filter::V, Some(Filter::Hv)),
	(Filter::Copy, Some(Filter::V)),
	(Filter::H, Some(Filter::V)),
	(Filter::H, Some(Filter::Hv)),
	(Filter::H, Some(Filter::V)),
];

/// The plan for a displacement of `fx` and `fy` quarter samples.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	requires
		fx < 4,
		fy < 4,
	ensures
		r.wf(),
))]
#[inline(always)]
fn plan(fx: u8, fy: u8) -> Plan {
	let (first, second) = PLANS[(4 * fy + fx) as usize];
	// Three quarters lie nearer the next sample. Off both axes and both half samples, the first kernel
	// takes the nearer row and the second the nearer column; elsewhere the first takes either.
	let near_x = if fx == 3 { 1 } else { 0 };
	let near_y = if fy == 3 { 1 } else { 0 };
	let diagonal = fx % 2 == 1 && fy % 2 == 1;
	Plan {
		first,
		dx: if diagonal { 0 } else { near_x },
		dy: near_y,
		second,
		dx2: if diagonal { near_x } else { 0 },
	}
}

/// Runs a plan's kernels over the `(w + 6)` by `(h + 6)` footprint at `origin` in `src`.
/// Returns false before any kernel call if the block or footprint fails the runtime check.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
	requires
		plan.wf(),
	ensures
		(w == 4 || w == 8 || w == 16)
			&& 1 <= h <= 16
			&& w <= dst_stride <= u32::MAX
			&& stride <= u32::MAX
			&& (h - 1) * dst_stride + w <= old(dst).len()
			&& origin + (h + 5) * stride + w + 6 <= src.len() ==> ok,
		final(dst).len() == old(dst).len(),
))]
#[inline(always)]
#[expect(
	clippy::too_many_arguments,
	reason = "the kernels' memory contract, spelled out for the proof"
)]
fn apply(
	kernels: &Kernels,
	write: Write,
	dst: &mut [u8],
	dst_stride: usize,
	src: &[u8],
	origin: usize,
	stride: usize,
	w: usize,
	h: usize,
	plan: Plan,
) -> bool {
	// Derive the kernels' bounds solely from this check, even for callers outside Verus.
	if !within(dst.len(), dst_stride, src.len(), origin, stride, [w, h], 6) {
		return false;
	}
	let Plan {
		first,
		dx,
		dy,
		second,
		dx2,
	} = plan;
	proof! {
		assert(origin + dy * stride + dx + (h + 4) * stride + w + 5 <= src.len()) by (nonlinear_arith)
			requires
				dx <= 1,
				dy <= 1,
				origin + (h + 5) * stride + w + 6 <= src.len(),
		;
		assert(origin + dx2 + (h + 4) * stride + w + 5 <= src.len()) by (nonlinear_arith)
			requires
				dx2 <= 1,
				origin + (h + 5) * stride + w + 6 <= src.len(),
		;
	}
	let at = origin + dy * stride + dx;
	let Some(second) = second else {
		// SAFETY: Verus proves this step stays within the checked footprint.
		unsafe { filter(kernels, first, write, dst, dst_stride, src, at, stride, w, h) };
		return true;
	};
	let at2 = origin + dx2;
	match write {
		// The second kernel averages with the first's samples where they lie.
		Write::Put => {
			// SAFETY: Verus proves both steps stay within the checked footprint.
			unsafe {
				filter(kernels, first, Write::Put, dst, dst_stride, src, at, stride, w, h);
				filter(kernels, second, Write::Average, dst, dst_stride, src, at2, stride, w, h);
			}
		}
		// Averages round, so the two steps' comes before the one with `dst`.
		Write::Average => {
			let mut both = [0u8; 256];
			proof! {
				assert((h - 1) * 16 + w <= 256) by (nonlinear_arith)
					requires
						h <= 16,
						w <= 16,
				;
			}
			// SAFETY: as above, with `h` rows of 16 in `both`.
			unsafe {
				filter(kernels, first, Write::Put, &mut both, 16, src, at, stride, w, h);
				filter(kernels, second, Write::Average, &mut both, 16, src, at2, stride, w, h);
				blend(kernels, dst, dst_stride, &both, w, h);
			}
		}
	}
	true
}

/// Check a block and its source footprint, with `extra` more columns and rows for a single
/// filter (5), a whole prediction (6), or a blend (0). No preconditions on the caller.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(ok =>
	ensures
		ok <==> {
			let w = block[0];
			let h = block[1];
			&&& w == 4 || w == 8 || w == 16
			&&& 1 <= h <= 16
			&&& w <= dst_stride <= u32::MAX
			&&& src_stride <= u32::MAX
			&&& (h - 1) * dst_stride + w <= dst_len
			&&& origin + (h - 1 + extra) * src_stride + w + extra <= src_len
		},
))]
#[inline(always)]
fn within(
	dst_len: usize,
	dst_stride: usize,
	src_len: usize,
	origin: usize,
	src_stride: usize,
	block: [usize; 2],
	extra: u8,
) -> bool {
	let [w, h] = block;
	if !matches!(w, 4 | 8 | 16) || !(1..=16).contains(&h) || dst_stride < w || origin > src_len {
		return false;
	}
	if dst_stride > u32::MAX as usize || src_stride > u32::MAX as usize {
		return false;
	}
	// The row spans fit in u64. Subtract the origin first, since it can be as large as usize::MAX.
	proof! {
		assert((h - 1) * dst_stride + w <= u64::MAX) by (nonlinear_arith)
			requires 1 <= h <= 16, dst_stride <= u32::MAX, w <= 16;
		assert((h - 1 + extra) * src_stride + w + extra <= u64::MAX) by (nonlinear_arith)
			requires 1 <= h <= 16, src_stride <= u32::MAX, w <= 16, extra <= u8::MAX;
	}
	let rows = h as u64 - 1;
	let extra = extra as u64;
	rows * dst_stride as u64 + w as u64 <= dst_len as u64
		&& (rows + extra) * src_stride as u64 + w as u64 + extra <= (src_len - origin) as u64
}

/// Copies the `w` by `h` footprint at (`x0`, `y0`), which may lie anywhere, into `scratch`
/// with [`SCRATCH_STRIDE`], clamping each coordinate into the picture as 8-228 and 8-229 do.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		plane.wf(),
		-0x4000_0000 <= x0 <= 0x4000_0000,
		-0x4000_0000 <= y0 <= 0x4000_0000,
		w <= SCRATCH_STRIDE,
		h <= SCRATCH_STRIDE,
))]
fn emulate(scratch: &mut [u8; SCRATCH_STRIDE * SCRATCH_STRIDE], plane: &Plane, x0: i64, y0: i64, w: usize, h: usize) {
	let mut r: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			plane.wf(),
			-0x4000_0000 <= x0 <= 0x4000_0000,
			-0x4000_0000 <= y0 <= 0x4000_0000,
			w <= SCRATCH_STRIDE,
			h <= SCRATCH_STRIDE,
			r <= h,
		decreases h - r,
	))]
	while r < h {
		let sy = clamp_i64(y0 + r as i64, plane.height);
		let mut c: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				plane.wf(),
				-0x4000_0000 <= x0 <= 0x4000_0000,
				w <= SCRATCH_STRIDE,
				h <= SCRATCH_STRIDE,
				r < h,
				c <= w,
				sy < plane.height,
			decreases w - c,
		))]
		while c < w {
			let sx = clamp_i64(x0 + c as i64, plane.width);
			proof! {
				assert((sy + PAD) * plane.stride + sx + PAD < plane.data.len()) by (nonlinear_arith)
					requires
						sy < plane.height,
						sx < plane.width,
						plane.stride == plane.width + 2 * PAD,
						plane.data.len() == plane.stride * (plane.height + 2 * PAD),
				;
				assert(r * SCRATCH_STRIDE + c < SCRATCH_STRIDE * SCRATCH_STRIDE) by (nonlinear_arith)
					requires
						r < SCRATCH_STRIDE,
						c < SCRATCH_STRIDE,
				;
			}
			scratch[r * SCRATCH_STRIDE + c] = plane.data[(sy + PAD) * plane.stride + sx + PAD];
			c += 1;
		}
		r += 1;
	}
}

/// `Clip3(0, len - 1, i)`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	requires
		1 <= len <= MAX_DIM,
	ensures
		r < len,
))]
fn clamp_i64(i: i64, len: usize) -> usize {
	if i < 0 {
		0
	} else if i >= len as i64 {
		len - 1
	} else {
		i as usize
	}
}

/// Averages a block, rounding up, with `b`'s, whose rows are 16 apart.
///
/// # Safety
/// The precondition, which Verus proves [`apply`] meets and nothing here checks.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		w == 4 || w == 8 || w == 16,
		1 <= h <= 16,
		dst_stride >= w,
		(h - 1) * dst_stride + w <= old(dst).len(),
		b.len() == 256,
	ensures
		final(dst).len() == old(dst).len(),
))]
#[inline(always)]
unsafe fn blend(kernels: &Kernels, dst: &mut [u8], dst_stride: usize, b: &[u8], w: usize, h: usize) {
	debug_assert!(within(dst.len(), dst_stride, b.len(), 0, 16, [w, h], 0));
	// SAFETY: the precondition covers `h` rows of `w` in `dst` and `b`, all that copying's kernels
	// touch, and `Kernels::new` fills the table only with kernels this CPU runs.
	unsafe {
		kernels.kernel(Filter::Copy, Write::Average, w)(dst.as_mut_ptr(), dst_stride, b.as_ptr(), 16, h);
	}
}

/// `dst = (dst + b + 1) >> 1` over a block, with `b`'s rows 16 apart.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		1 <= h <= 16,
		w <= 16,
		dst_stride >= w,
		(h - 1) * dst_stride + w <= old(dst).len(),
		b.len() == 256,
	ensures
		final(dst).len() == old(dst).len(),
))]
fn average(dst: &mut [u8], dst_stride: usize, b: &[u8], w: usize, h: usize) {
	let mut y: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			1 <= h <= 16,
			w <= 16,
			dst_stride >= w,
			(h - 1) * dst_stride + w <= dst.len(),
			dst.len() == old(dst).len(),
			b.len() == 256,
			y <= h,
		decreases h - y,
	))]
	while y < h {
		let mut x: usize = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant
				1 <= h <= 16,
				w <= 16,
				dst_stride >= w,
				(h - 1) * dst_stride + w <= dst.len(),
				dst.len() == old(dst).len(),
				b.len() == 256,
				y < h,
				x <= w,
			decreases w - x,
		))]
		while x < w {
			proof! {
				assert(y * dst_stride + x < dst.len()) by (nonlinear_arith)
					requires
						y < h,
						x < w,
						(h - 1) * dst_stride + w <= dst.len(),
				;
				assert(y * 16 + x < 256) by (nonlinear_arith)
					requires
						y < 16,
						x < 16,
				;
			}
			let i = y * dst_stride + x;
			dst[i] = ((dst[i] as u16 + b[y * 16 + x] as u16 + 1) >> 1) as u8;
			x += 1;
		}
		y += 1;
	}
}

impl Kernels {
	/// The table of set `set`, when this CPU runs it.
	pub fn new(set: Set) -> Option<Self> {
		let luma = match set {
			Set::Scalar => kernels::scalar::LUMA,
			Set::Portable => kernels::portable::LUMA,
			#[cfg(any(
				all(target_arch = "aarch64", target_feature = "neon"),
				all(target_arch = "x86_64", target_feature = "sse2")
			))]
			Set::Baseline => simd::LUMA,
			#[cfg(target_arch = "x86_64")]
			Set::Intrinsics if std::is_x86_feature_detected!("avx2") => {
				let [w4, w8, _] = simd::LUMA;
				[w4, w8, kernels::intrinsics::LUMA16]
			}
			#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
			Set::Asm if std::is_x86_feature_detected!("avx2") => {
				let [w4, w8, _] = simd::LUMA;
				[w4, w8, kernels::asm::LUMA16]
			}
			_ => return None,
		};
		Some(Self { set, luma })
	}

	/// The fastest kernels this CPU runs: one choice at startup, never a fallback per call.
	pub fn detect() -> Self {
		[Set::Asm, Set::Intrinsics, Set::Baseline, Set::Portable]
			.into_iter()
			.find_map(Self::new)
			.expect("the portable kernels run everywhere")
	}

	/// The luma kernel for blocks `w` wide: 4, 8, or 16.
	#[inline(always)]
	fn kernel(&self, kind: Filter, write: Write, w: usize) -> Luma {
		self.luma[w / 8][kind as usize][write as usize]
	}

	/// Chroma's samples (8-266) over `h` rows of `w`, 2, 4, or 8, of Cb and of Cr: each from `at` in its
	/// half of `src`, displaced by eighths of a sample, into its half of `dst`.
	#[inline(always)]
	#[expect(clippy::too_many_arguments, reason = "a block's geometry")]
	pub fn chroma(
		&self,
		write: Write,
		dst: [&mut [u8]; 2],
		dst_stride: usize,
		src: [&[u8]; 2],
		at: usize,
		src_stride: usize,
		[w, h]: [usize; 2],
		fraction: [u8; 2],
	) {
		#[cfg(any(all(target_arch = "aarch64", target_feature = "neon"), target_arch = "x86_64"))]
		{
			#[cfg(target_arch = "x86_64")]
			use kernels::intrinsics::chroma;
			#[cfg(target_arch = "aarch64")]
			use simd::chroma;
			let vectors = match self.set {
				Set::Intrinsics | Set::Asm => true,
				Set::Baseline => cfg!(target_arch = "aarch64"),
				Set::Scalar | Set::Portable => false,
			};
			if vectors {
				// SAFETY: every such aarch64 target has NEON, by the `cfg`, and `Kernels::new` makes the
				// AVX2 sets only where this CPU has it.
				unsafe {
					match w {
						8 => chroma::<8>(write, dst, dst_stride, src, at, src_stride, h, fraction),
						4 => chroma::<4>(write, dst, dst_stride, src, at, src_stride, h, fraction),
						2 => chroma::<2>(write, dst, dst_stride, src, at, src_stride, h, fraction),
						w => unreachable!("no {w}-wide chroma block"),
					}
				}
				return;
			}
		}
		let plane = match self.set {
			Set::Scalar => kernels::scalar::chroma,
			_ => kernels::portable::chroma,
		};
		for (dst, src) in dst.into_iter().zip(src) {
			plane(write, dst, dst_stride, src, at, src_stride, [w, h], fraction);
		}
	}

	/// Runs one luma kernel over a block, as [`filter`] does, but checking its contract.
	#[cfg(any(test, fuzzing, feature = "internals"))]
	#[expect(clippy::too_many_arguments, reason = "the kernels' contract, spelled out")]
	pub fn filter(
		&self,
		kind: Filter,
		write: Write,
		dst: &mut [u8],
		dst_stride: usize,
		src: &[u8],
		origin: usize,
		src_stride: usize,
		[w, h]: [usize; 2],
	) {
		assert!(
			within(dst.len(), dst_stride, src.len(), origin, src_stride, [w, h], 5),
			"filter outside the kernels' contract"
		);
		// SAFETY: checked above.
		unsafe { filter(self, kind, write, dst, dst_stride, src, origin, src_stride, w, h) }
	}

	/// Averages a block as [`blend`] does, but checking its contract.
	#[cfg(any(test, fuzzing, feature = "internals"))]
	pub fn blend(&self, dst: &mut [u8], dst_stride: usize, b: &[u8], [w, h]: [usize; 2]) {
		assert!(
			within(dst.len(), dst_stride, b.len(), 0, 16, [w, h], 0),
			"blend outside its contract"
		);
		// SAFETY: checked above.
		unsafe { blend(self, dst, dst_stride, b, w, h) }
	}
}

#[cfg(test)]
mod tests;
