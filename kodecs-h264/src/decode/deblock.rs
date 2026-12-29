//! The deblocking filter (8.7) for progressive 4:2:0 frames.
#![forbid(unsafe_code)]

use super::mc::{PAD, Plane};
use super::picture::Motion;
use super::state::{Mbs, SliceParams};
use crate::api;
#[cfg(any(test, feature = "internals"))]
pub(crate) use crate::api::Edge;
use strength::Row;

mod strength;

/// Filters macroblock row `row` of the picture, once every macroblock it and the row below it
/// predict from is reconstructed.
pub fn row(planes: &mut [Plane; 3], motion: &Motion, mbs: &Mbs, slices: &[SliceParams], row: usize) {
	let current = Row::new(motion, mbs, row);
	// The first row has none above it, so it stands in for the one its macroblocks don't filter against.
	let above = Row::new(motion, mbs, row.saturating_sub(1));
	for col in 0..mbs.width {
		let params = &slices[current.slice[col] as usize];
		if params.disable != 1 {
			macroblock(planes, params, [&above, &current], [col, row]);
		}
	}
}

/// Filters the left and top edges of the macroblock at `at`, its column and row, and its inner edges
/// (8.7.1), luma first. It is in the second of `rows`.
#[inline(always)]
fn macroblock(planes: &mut [Plane; 3], params: &SliceParams, rows: [&Row; 2], at: [usize; 2]) {
	let [above, current] = rows;
	let [col, row] = at;
	let slice = current.slice[col];
	let left = col.saturating_sub(1);
	// With disable_deblocking_filter_idc 2, edges shared with another slice stay unfiltered.
	let outer = [
		col > 0 && (params.disable != 2 || current.slice[left] == slice),
		row > 0 && (params.disable != 2 || above.slice[col] == slice),
	];
	let strengths = strength::strengths(rows, col, outer);

	if strengths.0 == [0; 4] {
		return;
	}
	let qps = [current.qp[left], above.qp[col], current.qp[col]];
	let [cb, cr] = params.chroma_qp_offset;
	for (plane, offset) in planes.iter_mut().zip([None, Some(cb), Some(cr)]) {
		// The core takes the footprint from p3 of both outer edges. Plane padding
		// supplies the margins even at the top left of a picture.
		let n = if offset.is_some() { 8 } else { 16 };
		let start = (row * n + PAD - 4) * plane.stride + col * n + PAD - 4;
		assert!(
			api::deblock(
				&mut plane.data[start..],
				plane.stride,
				strengths.0,
				qps,
				params.alpha_offset,
				params.beta_offset,
				offset,
			),
			"a padded macroblock"
		);
	}
}

/// Single-edge entry points for the kernel benchmarks and differential tests.
#[cfg(any(test, feature = "internals"))]
impl Edge {
	pub(crate) fn new(bs: [u8; 4], index_a: usize, index_b: usize) -> Self {
		api::edge(bs, index_a, index_b).expect("clipped indices and a valid boundary strength")
	}

	pub(crate) fn luma(self, data: &mut [u8], origin: usize, stride: usize, horizontal: bool) {
		let start = origin - if horizontal { 4 * stride } else { 4 };
		assert!(api::filter_edge(&mut data[start..], stride, horizontal, false, self));
	}

	pub(crate) fn chroma<const N: usize, const PLANES: usize>(
		self,
		planes: [&mut [u8]; PLANES],
		origin: usize,
		stride: usize,
		horizontal: bool,
	) {
		assert_eq!(N, 8 * PLANES);
		let start = origin - if horizontal { 4 * stride } else { 4 };
		for data in planes {
			assert!(api::filter_edge(&mut data[start..], stride, horizontal, true, self));
		}
	}
}

#[cfg(test)]
mod test;
