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
	// Both planes of a pair have the same padded stride. A different QP offset
	// needs its own set of thresholds and therefore a separate pass.
	let [y, cb, cr] = planes;
	filter(y, None, None, at, params, strengths, qps);
	let [u, v] = params.chroma_qp_offset;
	if u == v {
		filter(cb, Some(cr), Some(u), at, params, strengths, qps);
	} else {
		filter(cb, None, Some(u), at, params, strengths, qps);
		filter(cr, None, Some(v), at, params, strengths, qps);
	}
}

#[inline(always)]
fn filter(
	plane: &mut Plane,
	second: Option<&mut Plane>,
	offset: Option<i32>,
	[col, row]: [usize; 2],
	params: &SliceParams,
	strengths: strength::Strengths,
	qps: [i8; 3],
) {
	let n = if offset.is_some() { 8 } else { 16 };
	let start = (row * n + PAD - 4) * plane.stride + col * n + PAD - 4;
	let other = second.map_or(&mut [][..], |p| {
		assert_eq!(p.stride, plane.stride);
		&mut p.data[start..]
	});
	assert!(
		api::deblock(
			&mut plane.data[start..],
			other,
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

/// Single-edge entry points for the kernel benchmarks and differential tests.
#[cfg(any(test, feature = "internals"))]
impl Edge {
	pub(crate) fn new(bs: [u8; 4], index_a: usize, index_b: usize) -> Self {
		api::edge(bs, index_a, index_b).expect("clipped indices and a valid boundary strength")
	}

	pub(crate) fn luma(self, data: &mut [u8], origin: usize, stride: usize, horizontal: bool) {
		let start = origin - if horizontal { 4 * stride } else { 4 };
		assert!(api::filter_edge(
			&mut data[start..],
			&mut [],
			stride,
			horizontal,
			false,
			self
		));
	}

	pub(crate) fn chroma<const N: usize, const PLANES: usize>(
		self,
		planes: [&mut [u8]; PLANES],
		origin: usize,
		stride: usize,
		horizontal: bool,
	) {
		assert!(matches!(PLANES, 1 | 2));
		assert_eq!(N, 8 * PLANES);
		let start = origin - if horizontal { 4 * stride } else { 4 };
		let mut planes = planes.into_iter();
		let first = &mut planes.next().unwrap()[start..];
		let other = planes.next().map_or(&mut [][..], |p| &mut p[start..]);
		assert!(api::filter_edge(first, other, stride, horizontal, true, self));
	}
}

#[cfg(test)]
mod test;
