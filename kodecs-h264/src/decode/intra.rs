//! Intra prediction (8.3) into the decoder's padded plane.
#![forbid(unsafe_code)]

use super::mc::{PAD, Plane};
use crate::api;
pub use crate::api::Edges;
use crate::syntax::Error;

impl Edges {
	/// The neighbours of a luma block one or two 4x4 blocks wide in scan order.
	pub fn block(blk: usize, step: usize, neighbours: [bool; 4]) -> Self {
		api::block_edges(blk, step, neighbours).expect("aligned luma block")
	}
}

/// A neighbour is unavailable or forces DC when it has no mode.
#[cfg(feature = "encode")]
pub fn predicted4x4(a: Option<Option<u8>>, b: Option<Option<u8>>) -> u8 {
	api::predicted4x4(a.flatten(), b.flatten())
}

#[inline]
fn predict(plane: &mut Plane, x: usize, y: usize, size: u8, mode: u8, edges: Edges) -> Result<(), Error> {
	let corner = (y + PAD - 1) * plane.stride + x + PAD - 1;
	api::predict(&mut plane.data[corner..], plane.stride, size, mode, edges)
		.then_some(())
		.ok_or(Error::Range)
}

#[cfg(any(test, feature = "internals"))]
pub fn pred4x4(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	predict(plane, x, y, 4, mode, edges)
}

#[cfg(any(test, feature = "encode", feature = "internals"))]
pub fn pred8x8(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	predict(plane, x, y, 8, mode, edges)
}

#[cfg(feature = "encode")]
pub fn pred16x16(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	predict(plane, x, y, 16, mode, edges)
}

#[cfg(feature = "encode")]
pub fn pred_chroma(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	predict(plane, x, y, 0, mode, edges)
}

#[cfg(test)]
mod test;
