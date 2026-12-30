//! Slice data (7.3.4). `decode_slice.rt` parses, predicts, and reconstructs the macroblocks; this lends it the picture,
//! its references, and what the headers say.
#![forbid(unsafe_code)]

use std::sync::Arc;

use super::mc::Kernels;
use super::picture::Picture;
use super::state::Mbs;
pub use crate::api::Progress;
use crate::api::{self, Colocated, Reference, SliceConfig, Weighting};
use crate::syntax::{Error, Pps, Profile, SliceHeader, SliceType, Sps, Weight};

/// The most entries of a list (7.4.3).
const LIST: usize = 32;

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

/// Where a slice's decoding stands between pieces of its data.
pub struct Cursor(api::Cursor);

impl Cursor {
	/// The start of the data of the slice with this header.
	pub fn new(header: &SliceHeader, pps: &Pps) -> Result<Self, Error> {
		api::Cursor::new(
			header.first_mb_in_slice as usize,
			header.slice_qp,
			// Without the NAL unit's header byte.
			header.header_bit_size.checked_sub(8).ok_or(Error::Eof)?,
			header.slice_type,
			pps.entropy_coding_mode.then_some(header.cabac_init_idc),
		)
		.map(Self)
	}

	/// The next macroblock's address.
	pub fn addr(&self) -> usize {
		self.0.addr()
	}

	/// Checks, once the whole RBSP has arrived and [`Slice::decode`] returned [`Progress::Done`], that the RBSP's
	/// trailing bits follow the slice's last macroblock and nothing else does.
	pub fn finish(&mut self, rbsp: &[u8]) -> Result<(), Error> {
		self.0.finish(rbsp)
	}
}

/// What decoding a slice's macroblocks needs.
pub struct Slice<'a> {
	/// The kernels.
	pub kernels: Kernels,
	/// The slice's header and parameter sets.
	pub header: &'a SliceHeader,
	pub sps: &'a Sps,
	pub pps: &'a Pps,
	/// `RefPicList0` and `RefPicList1`, `None` where a list holds no picture.
	pub refs: [&'a [Option<Ref>]; 2],
	/// The slice's index into the picture's deblocking parameters.
	pub index: u32,
	/// The current picture's `PicOrderCnt`.
	pub poc: i32,
}

impl Slice<'_> {
	/// Decodes the macroblocks the slice data so far completes into `pic` and `mbs`, from where `cursor` stands.
	///
	/// `rbsp` is the slice's RBSP as far as it has arrived, and `complete` says whether that is all of it. The macroblocks
	/// decoded, and any error, are the same however the RBSP is split.
	pub fn decode(
		&self,
		pic: &mut Picture,
		mbs: &mut Mbs,
		rbsp: &[u8],
		complete: bool,
		cursor: &mut Cursor,
	) -> Result<Progress, Error> {
		let [y, cb, cr] = &mut pic.planes;
		api::decode(
			&self.config()?,
			&mut y.data,
			&mut cb.data,
			&mut cr.data,
			&mut pic.motion,
			mbs,
			rbsp,
			complete,
			&mut cursor.0,
		)
	}

	fn config(&self) -> Result<SliceConfig<'_>, Error> {
		let Self { header, sps, pps, .. } = *self;
		if self.refs.iter().any(|list| list.len() > LIST) {
			return Err(Error::Range);
		}
		let refs = self
			.refs
			.map(|list| std::array::from_fn(|i| reference(list.get(i).and_then(Option::as_ref))));
		let motion = self.refs[1].first().and_then(Option::as_ref).map(|r| &r.pic.motion);
		let scaling = pps.scaling.as_ref().or(sps.scaling.as_ref());
		let table = header.weights.as_ref();
		let none = Weight {
			luma_weight: 0,
			luma_offset: 0,
			chroma_weight: [0; 2],
			chroma_offset: [0; 2],
		};
		let weights = |list: Option<&Vec<Weight>>| {
			std::array::from_fn(|i| list.and_then(|list| list.get(i)).copied().unwrap_or(none))
		};
		Ok(SliceConfig {
			width: sps.width_mbs as usize,
			height: sps.height_mbs as usize,
			refs,
			active: self.refs.map(<[_]>::len),
			colocated: Colocated {
				intra: motion.map_or(&[], |m| &m.intra),
				mv: motion.map_or(&[], |m| &m.mv),
				ref_idx: motion.map_or(&[], |m| &m.ref_idx),
				refs: motion.map_or(&[], |m| &m.refs),
			},
			kind: header.slice_type,
			index: self.index,
			first: header.first_mb_in_slice as usize,
			constrained: pps.constrained_intra_pred,
			chroma_qp_offset: [pps.chroma_qp_index_offset, pps.second_chroma_qp_index_offset],
			transform_8x8: pps.transform_8x8_mode,
			extended_levels: sps.profile == Profile::High,
			lists_4x4: scaling.map_or(&[], |m| &m.lists_4x4),
			lists_8x8: scaling.map_or(&[], |m| &m.lists_8x8),
			poc: self.poc,
			direct_spatial: header.direct_spatial_mv_pred,
			direct_8x8: sps.direct_8x8_inference,
			wide_vectors: api::wide_vectors(sps),
			weighting: match (header.slice_type, table) {
				(_, Some(_)) => Weighting::Explicit,
				(SliceType::B, None) if pps.weighted_bipred_idc == 2 => Weighting::Implicit,
				_ => Weighting::Default,
			},
			luma_log2_denom: table.map_or(0, |t| t.luma_log2_denom),
			chroma_log2_denom: table.map_or(0, |t| t.chroma_log2_denom),
			weights: [weights(table.map(|t| &t.l0)), weights(table.map(|t| &t.l1))],
			scalar: self.kernels != Kernels::Simd,
		})
	}
}

/// A list's entry as `decode_slice.rt` takes it.
fn reference(entry: Option<&Ref>) -> Reference<'_> {
	let Some(entry) = entry else {
		return Reference {
			present: false,
			y: &[],
			cb: &[],
			cr: &[],
			id: 0,
			poc: 0,
			long_term: false,
		};
	};
	let [y, cb, cr] = &entry.pic.planes;
	Reference {
		present: true,
		y: &y.data,
		cb: &cb.data,
		cr: &cr.data,
		id: entry.id,
		poc: entry.poc,
		long_term: entry.long_term,
	}
}

#[cfg(test)]
mod test;
