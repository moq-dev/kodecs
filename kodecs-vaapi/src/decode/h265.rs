//! The H.265 decoder.
//!
//! Ported from discord/cros-codecs's `decoder/stateless/h265.rs` and
//! `decoder/stateless/h265/vaapi.rs` (BSD-3-Clause), driving libva directly the
//! way the H.264 decoder beside it does. The reference picture set (8.3.2),
//! reference list construction (8.3.4), and DPB output (C.5.2) follow the
//! specification as cros-codecs does, with the screen content and range
//! extension paths left out: a sequence that needs them is rejected up front.
//!
//! Output follows C.5.2's bumping, which works from the SPS's reorder limit
//! rather than the DPB size, so a stream coded without reordering comes out the
//! moment each picture decodes.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context as _};
use kodecs_h265::{Nalu, ParseError, Parser, Pps, ScalingLists, SliceHeader, SliceType, Sps, Unit};

use super::{run, Bounds, DecodeErrorKind, Format, Handle, Health, Sequence};
use crate::codec::h265::dpb::{Dpb, DpbEntry};
use crate::codec::h265::picture::{PictureData, Reference};
use crate::codec::Codec;
use crate::{
	bindings, Display, Picture, VAProfile, VA_INVALID_ID, VA_PICTURE_HEVC_INVALID, VA_PICTURE_HEVC_LONG_TERM_REFERENCE,
	VA_PICTURE_HEVC_RPS_LT_CURR, VA_PICTURE_HEVC_RPS_ST_CURR_AFTER, VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
	VA_SLICE_DATA_FLAG_ALL,
};

/// The most pictures a DPB holds (A.4.2).
const MAX_DPB_SIZE: usize = 16;

/// The largest access unit a Main or Main 10 stream sends: Level 6.2 High tier's `MaxCPB` of
/// 800,000 (Table A.8) units of `CpbNalFactor`, 1,100 bits for those profiles (A.4.2), in bytes. The CPB holds
/// a whole access unit, so no conforming one is larger, and each NAL unit is bounded by it too.
const MAX_ACCESS_UNIT_BYTES: usize = 800_000 * 1_100 / 8;

/// The most reference pictures a VA picture parameter buffer lists.
const MAX_VA_REFERENCES: usize = 15;
/// MaxLumaPs for Level 6.2, Table A.8.
const MAX_LUMA_SAMPLES_LEVEL_6_2: u32 = 35_651_584;

/// A parsed slice and the parameter sets it used.
struct Slice<'a> {
	nalu: Nalu<'a>,
	header: SliceHeader,
	pps: Arc<Pps>,
	sps: Arc<Sps>,
}

impl Slice<'_> {
	fn inherit(&mut self, independent: &Slice<'_>) -> anyhow::Result<()> {
		// The native PPS only names its SPS. A refreshed PPS can compare equal
		// even when a replacement SPS changes the syntax of the slice header.
		if self.pps != independent.pps || self.sps != independent.sps {
			bail!("dependent slice segment changes parameter sets");
		}
		self.header.inherit(&independent.header);
		Ok(())
	}
}

/// The H.265 decoder.
pub(super) struct Decoder {
	pub(super) bounds: Bounds,
	parser: Parser,
	dpb: Dpb<Handle>,
	/// PrevTid0Pic and stream-start state of 8.3.1.
	pub(crate) poc_tracker: kodecs_h265::PocTracker,
	/// NoRaslOutputFlag of the last IRAP picture, which decides whether the
	/// RASL pictures after it can be decoded at all.
	irap_no_rasl_output_flag: bool,
	/// VA state for the active sequence, rebuilt when the SPS changes something
	/// the config, context, or surface pool depends on.
	pub(super) sequence: Option<Rc<Sequence>>,
	/// Pictures bumped out of the DPB, in output order, awaiting download.
	pub(super) ready: Vec<Handle>,
	pub(super) health: Rc<Health>,
	/// Drop order: everything above borrows the display.
	display: Display,
}

/// What to undo if the access unit fails before the picture commits.
enum Rollback {
	/// No picture is open (including after EOS or EOB).
	None,
	/// Setup and trailing pictures can change references and append to the
	/// ready queue. The original handles keep their pending VA work alive.
	Restore {
		dpb: Dpb<Handle>,
		ready_len: usize,
		sequence: Option<Rc<Sequence>>,
		sequence_changed: bool,
		/// A mid-picture VA failure rebuilt the context. Keep that replacement
		/// instead of restoring the sequence captured before the picture.
		keep_sequence: bool,
	},
	/// Once an IRAP is admitted, its POCs can alias the old references.
	/// Release any output still due, and skip the RASL pictures that would predict across it.
	Drain,
}

/// The picture being assembled, held across the slices that make it up.
struct CurrentPicture<'a> {
	pic: PictureData,
	poc_update: kodecs_h265::PocUpdate,
	/// The SPS the picture was begun with.
	sps: Arc<Sps>,
	/// The reference picture set derived for it (8.3.2).
	rps: RefPicSet,
	/// The DPB's reference pictures, in the order the picture parameters list
	/// them, which is what a slice's reference lists index into.
	references: Vec<DpbEntry<Handle>>,
	handle: Handle,
	picture: Picture<crate::PictureNew, Handle>,
	/// The last slice's parameters and data, held back one slice so the final
	/// one can be marked as the last of the picture.
	last_slice: Option<(bindings::VASliceParameterBufferHEVC, Nalu<'a>)>,
}

/// The reference picture set of one picture (8.3.2). A missing entry is a
/// reference the stream names but the DPB does not hold.
#[derive(Default)]
struct RefPicSet {
	st_curr_before: Vec<Option<DpbEntry<Handle>>>,
	st_curr_after: Vec<Option<DpbEntry<Handle>>>,
	st_foll: Vec<Option<DpbEntry<Handle>>>,
	lt_curr: Vec<Option<DpbEntry<Handle>>>,
	lt_foll: Vec<Option<DpbEntry<Handle>>>,
}

impl RefPicSet {
	fn lists(&self) -> [&[Option<DpbEntry<Handle>>]; 5] {
		[
			&self.st_curr_before,
			&self.st_curr_after,
			&self.st_foll,
			&self.lt_curr,
			&self.lt_foll,
		]
	}

	/// 8.3.4: the reference picture lists of a slice, each as long as the
	/// slice's active reference count.
	fn ref_pic_lists(&self, hdr: &SliceHeader) -> anyhow::Result<[Vec<Option<DpbEntry<Handle>>>; 2]> {
		if matches!(hdr.type_, SliceType::I) {
			return Ok(Default::default());
		}

		// RefPicListTemp0 and RefPicListTemp1 (8-8, 8-10) repeat these until
		// they are long enough, so an entry is picked modulo their length.
		let before = || self.st_curr_before.iter();
		let after = || self.st_curr_after.iter();
		let long = || self.lt_curr.iter();
		let temp0: Vec<_> = before().chain(after()).chain(long()).collect();
		if temp0.is_empty() {
			return Err(anyhow!(DecodeErrorKind::MissingReference)
				.context("invalid stream: an inter slice whose reference picture set holds nothing to predict from"));
		}
		let temp1: Vec<_> = after().chain(before()).chain(long()).collect();

		let rplm = &hdr.ref_pic_list_modification;
		let build = |temp: &[&Option<DpbEntry<Handle>>], active_minus1: u8, modified: bool, entries: &[u32]| {
			(0..=usize::from(active_minus1))
				.map(|index| {
					// 8-9 and 8-11.
					let index = if modified {
						entries.get(index).map_or(index, |&entry| entry as usize)
					} else {
						index
					};
					temp[index % temp.len()].clone()
				})
				.collect::<Vec<_>>()
		};

		let list0 = build(
			&temp0,
			hdr.num_ref_idx_l0_active_minus1,
			rplm.ref_pic_list_modification_flag_l0,
			&rplm.list_entry_l0,
		);
		let list1 = if matches!(hdr.type_, SliceType::B) {
			build(
				&temp1,
				hdr.num_ref_idx_l1_active_minus1,
				rplm.ref_pic_list_modification_flag_l1,
				&rplm.list_entry_l1,
			)
		} else {
			Vec::new()
		};

		Ok([list0, list1])
	}
}

impl Decoder {
	pub(super) fn new(display: Display) -> Self {
		Self {
			bounds: Bounds::default(),
			parser: Parser::new(MAX_ACCESS_UNIT_BYTES),
			dpb: Dpb::default(),
			poc_tracker: kodecs_h265::PocTracker::default(),
			irap_no_rasl_output_flag: false,
			sequence: None,
			ready: Vec::new(),
			health: Rc::default(),
			display,
		}
	}

	/// Decodes one access unit into the ready queue.
	pub(super) fn submit(&mut self, access_unit: &[u8], timestamp: u64) -> anyhow::Result<()> {
		let mut rollback = Rollback::None;
		let result = self.submit_inner(access_unit, timestamp, &mut rollback);
		if result.is_err() {
			match rollback {
				Rollback::None => {}
				Rollback::Restore {
					dpb,
					ready_len,
					sequence,
					sequence_changed,
					keep_sequence,
				} => {
					self.dpb = dpb;
					self.ready.truncate(ready_len);
					if (!keep_sequence || sequence_changed) && self.health.check().is_ok() {
						self.sequence = sequence;
					}
				}
				Rollback::Drain => {
					self.reset();
					self.irap_no_rasl_output_flag = true;
				}
			}
		}
		result
	}

	fn submit_inner(&mut self, access_unit: &[u8], timestamp: u64, rollback: &mut Rollback) -> anyhow::Result<()> {
		// A skipped RASL still owns its dependent segments until the picture ends.
		let mut independent = None;
		let mut current = None;
		let mut started = false;

		for nalu in nalus(access_unit)? {
			let nalu = match nalu {
				Ok(nalu) => nalu,
				Err((kind, e)) => {
					// A damaged parameter set's id is unreadable, so every set it may have
					// replaced goes: slices fail until the stream sends them again.
					if !(kind <= 9 || (16..=21).contains(&kind)) {
						self.parser = Parser::new(MAX_ACCESS_UNIT_BYTES);
					}
					return Err(anyhow!(e).context(format!("parse {kind:?} header")));
				}
			};
			// A base-layer decoder discards the NAL units of every other layer
			// (Annex A), whose parameter set ids would collide with its own.
			if nalu.layer() > 0 {
				continue;
			}
			match self
				.parser
				.parse_unit(nalu, nalu.data().len())
				.context("parse H.265 unit")?
			{
				Unit::Slice { nalu, header, sps, pps } => {
					let mut slice = Slice { nalu, header, pps, sps };

					if independent.is_none() || slice.header.first_slice_segment_in_pic_flag {
						if started {
							return Err(
								anyhow!(DecodeErrorKind::Limit).context("access unit starts a second H.265 picture")
							);
						}
						started = true;
					}
					let dependent = slice.header.dependent_slice_segment_flag;
					if dependent {
						slice.inherit(
							independent
								.as_ref()
								.context("dependent slice segment without an independent segment in this picture")?,
						)?;
					} else if independent.is_none() {
						current = self.begin_picture(&slice, timestamp, rollback)?;
					}
					if let Some(picture) = current.as_mut() {
						self.decode_slice(picture, &slice)?;
					}
					if !dependent {
						independent = Some(slice);
					}
				}
				Unit::EndOfSequence { .. } | Unit::EndOfBitstream { .. } => {
					independent = None;
					if let Some(picture) = current.take() {
						self.finish_picture(picture, rollback)?;
					}
					*rollback = Rollback::None;
					// What follows decodes without reference to anything before,
					// so nothing before has to wait for it.
					self.drain();
					// Both markers clear the active picture. Their distinct POC resets
					// are selected by the typed variant below.
				}
				Unit::Vps { .. }
				| Unit::Sps { .. }
				| Unit::Pps { .. }
				| Unit::Unsupported { .. }
				| Unit::Other { .. } => {}
			}
			// The marker-specific tracker update is kept separate so the unit's
			// borrowed NAL does not outlive this loop iteration.
			if nalu.kind() == 36 {
				self.poc_tracker.end_of_sequence();
			} else if nalu.kind() == 37 {
				self.poc_tracker.end_of_bitstream();
			}
		}

		// Finishing here rather than on the next unit's first slice keeps the
		// hardware from holding a half-submitted picture between calls.
		if let Some(picture) = current {
			self.finish_picture(picture, rollback)?;
		}

		Ok(())
	}

	/// Moves the DPB to the ready queue and forgets the state the next picture
	/// would otherwise be derived against, so it starts the stream over.
	pub(super) fn reset(&mut self) {
		self.drain();
		self.poc_tracker.reset();
	}

	/// Moves everything left in the DPB to the ready queue.
	fn drain(&mut self) {
		self.ready.extend(self.dpb.drain().into_iter().map(|entry| entry.1));
		// What is left is reference pictures already output.
		self.dpb.clear();
	}

	/// Applies `sps`, rebuilding the VA config, context, and surface pool if it
	/// changes anything they depend on.
	fn apply_sps(&mut self, sps: &Sps) -> anyhow::Result<()> {
		let format = format(sps)?;
		self.bounds
			.check(format.coded, sps.profile_tier_level.general_level_idc)?;
		self.dpb.set_max_num_pics(format.max_dpb_frames);

		if self.sequence.as_ref().map(|sequence| &sequence.format) == Some(&format) {
			return Ok(());
		}

		// Surfaces are about to change shape, so let everything decoded against
		// the old sequence out first. Those handles keep their own surfaces (and
		// through them the old pool) alive until they are downloaded.
		self.drain();
		self.sequence = Some(Sequence::new_with_health(
			&self.display,
			format,
			self.bounds.depth,
			Rc::clone(&self.health),
		)?);
		Ok(())
	}

	/// Starts a picture: derives its order count and reference picture set,
	/// makes room in the DPB, and hands the driver the picture parameters.
	///
	/// Returns `None` for a RASL picture whose IRAP picture started the stream
	/// over, which may refer to pictures that were never decoded (8.1.3).
	fn begin_picture<'a>(
		&mut self,
		slice: &Slice<'a>,
		timestamp: u64,
		rollback: &mut Rollback,
	) -> anyhow::Result<Option<CurrentPicture<'a>>> {
		// Before the sequence it names, which nothing else may ever use, can replace the active one.
		if (8..=9).contains(&slice.nalu.kind()) && self.irap_no_rasl_output_flag {
			tracing::debug!("skipping RASL picture with POC LSB {}", slice.header.pic_order_cnt_lsb);
			return Ok(None);
		}

		let pps = &slice.pps;
		let sps = Arc::clone(&slice.sps);
		let sequence_before = self.sequence.clone();
		*rollback = Rollback::Restore {
			dpb: self.dpb.snapshot(),
			ready_len: self.ready.len(),
			sequence: sequence_before.clone(),
			sequence_changed: false,
			keep_sequence: false,
		};
		self.apply_sps(&sps)?;
		let sequence_changed = match (sequence_before.as_ref(), self.sequence.as_ref()) {
			(Some(before), Some(after)) => !Rc::ptr_eq(before, after),
			(None, None) => false,
			_ => true,
		};
		if sequence_changed {
			if let Rollback::Restore { sequence_changed, .. } = rollback {
				*sequence_changed = true;
			}
		}

		let max_pic_order_cnt_lsb = 1 << (sps.log2_max_pic_order_cnt_lsb_minus4 + 4);
		let (poc, poc_update) = self
			.poc_tracker
			.derive(&slice.nalu, &slice.header, sps.log2_max_pic_order_cnt_lsb_minus4)
			.context("picture order count overflows")?;
		let pic = PictureData::new_from_poc(&slice.header, slice.nalu.kind(), poc);

		let rps = self.derive_rps(slice, &sps, &pic, max_pic_order_cnt_lsb)?;
		self.update_dpb_before_decoding(&pic, &sps);

		let references = self.dpb.get_all_references();
		if references.len() > MAX_VA_REFERENCES {
			bail!(
				"invalid stream: {} reference pictures, more than the {MAX_VA_REFERENCES} a picture can use",
				references.len()
			);
		}

		// `apply_sps` above either kept the sequence or built a new one.
		let sequence = self.sequence.as_ref().expect("sequence built by apply_sps");
		let handle = sequence.handle(timestamp)?;

		let mut picture = Picture::new(Rc::clone(&sequence.context), handle.clone());
		let pic_param = build_pic_param(&pic, handle.surface.id(), &references, &rps, &sps, pps);
		picture.add_param(&pic_param)?;
		if let Some(lists) = scaling_lists(&sps, pps) {
			let iq = build_iq_matrix(&lists);
			picture.add_param(&iq)?;
		}

		if (16..=23).contains(&pic.nalu_type) {
			self.irap_no_rasl_output_flag = pic.no_rasl_output_flag;
			*rollback = Rollback::Drain;
		}
		// What the picture or its rollback discarded may have failed to sync.
		self.health.check()?;
		tracing::trace!("starting picture POC {}", pic.pic_order_cnt_val);
		Ok(Some(CurrentPicture {
			pic,
			poc_update,
			sps,
			rps,
			references,
			handle,
			picture,
			last_slice: None,
		}))
	}

	/// 8.3.2: derives the current picture's reference picture set and marks the
	/// DPB to match it.
	fn derive_rps(
		&mut self,
		slice: &Slice,
		sps: &Sps,
		pic: &PictureData,
		max_pic_order_cnt_lsb: i32,
	) -> anyhow::Result<RefPicSet> {
		let hdr = &slice.header;

		if (16..=23).contains(&pic.nalu_type) && pic.no_rasl_output_flag {
			self.dpb.mark_all_as_unused_for_ref();
		}

		let mut rps = RefPicSet::default();
		if !matches!(pic.nalu_type, 19 | 20) {
			let poc = pic.pic_order_cnt_val;

			// 8-5: the long-term pictures, found by the low bits of their order
			// count unless the stream sent the high bits too.
			let mut lt_curr = Vec::new();
			let mut lt_foll = Vec::new();
			for i in 0..usize::from(hdr.num_long_term_sps + hdr.num_long_term_pics) {
				let mut poc_lt = hdr.poc_lsb_lt[i] as i32;
				let msb = hdr.delta_poc_msb_present_flag[i];
				// Wraps rather than overflows: a hostile stream's lookup key only
				// fails to find a picture.
				if msb {
					poc_lt = poc_lt.wrapping_add(
						poc.wrapping_sub((hdr.delta_poc_msb_cycle_lt[i] as i32).wrapping_mul(max_pic_order_cnt_lsb))
							.wrapping_sub(poc & (max_pic_order_cnt_lsb - 1)),
					);
				}
				if hdr.used_by_curr_pic_lt[i] {
					lt_curr.push((poc_lt, msb));
				} else {
					lt_foll.push((poc_lt, msb));
				}
			}

			let find_long_term = |&(poc, msb): &(i32, bool)| {
				let found = if msb {
					self.dpb.find_ref_by_poc(poc)
				} else {
					self.dpb.find_ref_by_poc_masked(poc, max_pic_order_cnt_lsb - 1)
				};
				if found.is_none() {
					tracing::warn!("no long-term reference picture with POC {poc}");
				}
				found
			};
			rps.lt_curr = lt_curr.iter().map(find_long_term).collect();
			rps.lt_foll = lt_foll.iter().map(find_long_term).collect();
			for entry in rps.lt_curr.iter().chain(&rps.lt_foll).flatten() {
				entry.0.borrow_mut().set_reference(Reference::LongTerm);
			}

			// 8-6: the short-term pictures, after the long-term ones are marked
			// so a picture is never both.
			let st = if hdr.curr_rps_idx == sps.short_term_ref_pic_set.len() as u8 {
				&hdr.short_term_ref_pic_set
			} else {
				sps.short_term_ref_pic_set
					.get(usize::from(hdr.curr_rps_idx))
					.context("unknown short-term reference picture set")?
			};
			let find_short_term = |poc: i32| {
				let found = self.dpb.find_short_term_ref_by_poc(poc);
				if found.is_none() {
					tracing::warn!("no short-term reference picture with POC {poc}");
				}
				found
			};
			for i in 0..usize::from(st.num_negative_pics) {
				let entry = find_short_term(poc.wrapping_add(st.delta_poc_s0[i]));
				if st.used_by_curr_pic_s0[i] {
					rps.st_curr_before.push(entry);
				} else {
					rps.st_foll.push(entry);
				}
			}
			for i in 0..usize::from(st.num_positive_pics) {
				let entry = find_short_term(poc.wrapping_add(st.delta_poc_s1[i]));
				if st.used_by_curr_pic_s1[i] {
					rps.st_curr_after.push(entry);
				} else {
					rps.st_foll.push(entry);
				}
			}
		}

		// Every reference picture the set leaves out is no longer one.
		for entry in self.dpb.entries() {
			let kept = rps
				.lists()
				.iter()
				.any(|list| list.iter().flatten().any(|kept| Rc::ptr_eq(&kept.0, &entry.0)));
			if !kept {
				entry.0.borrow_mut().set_reference(Reference::None);
			}
		}

		Ok(rps)
	}

	/// C.5.2.2: empties the DPB at a picture that starts the stream over, and
	/// otherwise outputs and removes pictures until the current one fits.
	fn update_dpb_before_decoding(&mut self, pic: &PictureData, sps: &Sps) {
		if (16..=23).contains(&pic.nalu_type) && pic.no_rasl_output_flag {
			if pic.no_output_of_prior_pics_flag {
				self.dpb.clear();
			} else {
				self.drain();
			}
		} else {
			self.dpb.remove_unused();
			while self.dpb.needs_bumping(sps) {
				let Some(entry) = self.dpb.bump(false) else {
					break;
				};
				self.ready.push(entry.1);
			}
		}
	}

	/// Hands the driver one slice. The slice before it goes now; this one waits
	/// for the next, or for [`Decoder::finish_picture`] to mark it as the last.
	fn decode_slice<'a>(&mut self, current: &mut CurrentPicture<'a>, slice: &Slice<'a>) -> anyhow::Result<()> {
		// A slice may refer to a different PPS than the one that started the
		// picture, as long as it names the same sequence.
		let sps = &slice.sps;
		self.bounds.check(
			(
				u32::from(sps.pic_width_in_luma_samples),
				u32::from(sps.pic_height_in_luma_samples),
			),
			sps.profile_tier_level.general_level_idc,
		)?;
		if format(sps)? != format(&current.sps)? {
			bail!("invalid stream: the sequence changed between slices of one picture");
		}

		let [list0, list1] = current.rps.ref_pic_lists(&slice.header)?;
		for (name, list) in [("list0", &list0[..]), ("list1", &list1[..])] {
			for entry in list {
				let Some(entry) = entry else {
					return Err(anyhow!(DecodeErrorKind::MissingReference)
						.context(format!("{name} names a missing H.265 reference picture")));
				};
				entry.1.check_reference()?;
				if !current
					.references
					.iter()
					.any(|reference| Rc::ptr_eq(&reference.0, &entry.0))
				{
					return Err(anyhow!(DecodeErrorKind::MissingReference)
						.context(format!("{name} names a reference outside the active H.265 DPB")));
				}
			}
		}
		let slice_param = build_slice_param(slice, sps, &list0, &list1, &current.references)?;

		if let Some((param, nalu)) = current.last_slice.take() {
			add_slice(&mut current.picture, &param, nalu.data())?;
		}
		current.last_slice = Some((slice_param, slice.nalu));

		Ok(())
	}

	/// Submits the picture to the hardware, stores it in the DPB, and outputs
	/// what the store leaves over the reorder limit (C.5.2.3).
	fn finish_picture(&mut self, current: CurrentPicture<'_>, rollback: &mut Rollback) -> anyhow::Result<()> {
		let CurrentPicture {
			pic,
			poc_update,
			handle,
			mut picture,
			last_slice,
			..
		} = current;

		if let Some((mut param, nalu)) = last_slice {
			// Safe because the union is the initialized integer bitfield view.
			unsafe { param.LongSliceFlags.fields.set_LastSliceOfPic(1) };
			add_slice(&mut picture, &param, nalu.data())?;
		}
		if let Err(error) = run(picture, current.references.iter().map(|entry| &entry.1)) {
			if error.is_mid() {
				self.rebuild_context(handle, rollback)?;
				if let Rollback::Restore { keep_sequence, .. } = rollback {
					*keep_sequence = true;
				}
			}
			return Err(error.into_anyhow());
		}
		tracing::trace!("decoded picture POC {}", pic.pic_order_cnt_val);
		self.dpb
			.store_picture(Rc::new(RefCell::new(pic)), handle)
			.map_err(|e| anyhow!(DecodeErrorKind::Limit).context(format!("store picture in DPB: {e}")))?;

		// Only a stored picture advances the order count (8.3.1) and consumes
		// the stream start. A skipped RASL after a lost CRA does neither.
		self.poc_tracker.commit(poc_update);

		while self.dpb.needs_additional_bumping(&current.sps) {
			let Some(entry) = self.dpb.bump(false) else {
				break;
			};
			self.ready.push(entry.1);
		}
		super::retire(
			&self.ready,
			self.dpb.entries().iter().map(|entry| &entry.1),
			self.bounds.depth,
		);
		self.health.check()
	}

	/// Replaces a context left mid-picture by a render or end failure, first syncing `failed`, the
	/// picture's target, and every picture the new one may name. That includes those only `rollback`
	/// still holds: a reference that is never output leaves the DPB, before the picture that drops
	/// it is submitted, without passing through the ready queue.
	fn rebuild_context(&mut self, failed: Handle, rollback: &Rollback) -> anyhow::Result<()> {
		let restored = match rollback {
			Rollback::Restore { dpb, .. } => dpb.entries().as_slice(),
			Rollback::None | Rollback::Drain => &[],
		};
		let handles: Vec<_> = self
			.ready
			.iter()
			.cloned()
			.chain(self.dpb.entries().iter().chain(restored).map(|entry| entry.1.clone()))
			.chain([failed])
			.collect();
		for handle in handles {
			if let Err(error) = handle.sync() {
				if self.health.check().is_err() {
					return Err(error);
				}
				// A corrupt picture may report Ready/Skipped with a decode
				// error. It is failed for references, but its DMA is idle.
			}
		}
		let sequence = self.sequence.as_ref().context("missing decode sequence")?;
		self.sequence = Some(sequence.rebuild(&self.display, self.bounds.depth)?);
		Ok(())
	}
}

/// The NAL units of an Annex B access unit. A base-layer parameter set or slice with a damaged
/// header is an error, with the type its header names, rather than a unit skipped, which would
/// leave the decoder on the set it replaced; any other damaged unit (an SEI, an enhancement
/// layer's, say) is skipped. An access unit larger than any level allows is refused before it is
/// scanned, which bounds each unit within the parser's budget.
fn nalus(access_unit: &[u8]) -> anyhow::Result<impl Iterator<Item = Result<Nalu<'_>, (u8, ParseError)>>> {
	if access_unit.len() > MAX_ACCESS_UNIT_BYTES {
		return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
			"access unit of {} bytes exceeds the {MAX_ACCESS_UNIT_BYTES} any level allows",
			access_unit.len()
		)));
	}
	let mut starts = access_unit
		.windows(3)
		.enumerate()
		.filter(|(_, window)| *window == [0, 0, 1])
		.map(|(at, _)| at)
		.peekable();
	Ok(std::iter::from_fn(move || {
		let start = starts.next()? + 3;
		Some(&access_unit[start..starts.peek().copied().unwrap_or(access_unit.len())])
	})
	.filter(|bytes| bytes.iter().any(|&byte| byte != 0))
	.filter_map(|bytes| {
		let kind = (bytes[0] >> 1) & 0x3f;
		let layer = (bytes[0] & 1) << 5 | bytes.get(1).map_or(0, |byte| byte >> 3);
		match Nalu::new(bytes, MAX_ACCESS_UNIT_BYTES) {
			Ok(nalu) => Some(Ok(nalu)),
			Err(e) if layer == 0 && (kind <= 9 || (16..=21).contains(&kind) || matches!(kind, 32..=34)) => {
				Some(Err((kind, e)))
			}
			Err(_) => None,
		}
	}))
}

/// Checks that `sps` describes something this decoder handles, and returns what
/// its VA state is built for.
fn format(sps: &Sps) -> anyhow::Result<Format> {
	// A.3: Main, Main 10, and Main Still Picture, either named or claimed
	// through the compatibility flags, which is how a stream marks itself
	// decodable by a Main decoder.
	let ptl = &sps.profile_tier_level;
	let general = &ptl.general;
	if ptl.general_level_idc == 255 {
		return Err(anyhow!(DecodeErrorKind::Limit).context("H.265 Level 8.5 is outside the decoder's bounded scope"));
	}
	if sps.pic_size_in_samples_y > MAX_LUMA_SAMPLES_LEVEL_6_2 {
		return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
			"H.265 picture has {} luma samples, past Level 6.2",
			sps.pic_size_in_samples_y
		)));
	}
	let main = matches!(general.profile_idc, 1..=3) || general.profile_compatibility_flag[1..=3].contains(&true);
	if !main {
		return Err(anyhow!(DecodeErrorKind::Unsupported).context(format!(
			"only Main profile H.265 is supported, got general_profile_idc {}",
			general.profile_idc
		)));
	}
	if sps.chroma_format_idc != 1 {
		return Err(anyhow!(DecodeErrorKind::Unsupported).context(format!(
			"only 4:2:0 chroma is supported, got chroma_format_idc {}",
			sps.chroma_format_idc
		)));
	}
	if sps.bit_depth_luma_minus8 != 0 || sps.bit_depth_chroma_minus8 != 0 {
		return Err(anyhow!(DecodeErrorKind::Unsupported).context(format!(
			"only 8-bit samples are supported, got {}-bit luma and {}-bit chroma",
			sps.bit_depth_luma_minus8 + 8,
			sps.bit_depth_chroma_minus8 + 8
		)));
	}
	// H.265 codes interlaced video as a sequence of field pictures, each of
	// which would otherwise come out as a frame of half the height.
	if sps.vui.as_ref().is_some_and(|vui| vui.field_seq_flag) {
		return Err(anyhow!(DecodeErrorKind::Unsupported).context("interlaced H.265 is not supported"));
	}

	// The conformance window is in chroma samples, two luma samples each way
	// for 4:2:0.
	let (crop_right, crop_bottom) = if let Some(window) = sps.conformance_window.as_ref() {
		if window.left != 0 || window.top != 0 {
			return Err(anyhow!(DecodeErrorKind::Unsupported).context("left and top H.265 cropping is not supported"));
		}
		(window.right, window.bottom)
	} else {
		(0, 0)
	};
	let coded = (
		u32::from(sps.pic_width_in_luma_samples),
		u32::from(sps.pic_height_in_luma_samples),
	);
	let width = crop_right
		.checked_mul(2)
		.and_then(|crop| coded.0.checked_sub(crop))
		.context("invalid horizontal H.265 crop")?;
	let height = crop_bottom
		.checked_mul(2)
		.and_then(|crop| coded.1.checked_sub(crop))
		.context("invalid vertical H.265 crop")?;
	if width == 0 || height == 0 {
		bail!("visible size {width}x{height} is empty");
	}

	// What the level allows, or what the stream says it needs if that is more,
	// so a stream that understates its level still fits.
	let highest = usize::from(sps.max_sub_layers_minus1);
	let buffering = usize::from(sps.max_dec_pic_buffering_minus1[highest]) + 1;
	let max_dpb_frames = sps.max_dpb_size().max(buffering).min(MAX_DPB_SIZE);

	Ok(Format {
		codec: Codec::H265,
		// Main 10 and Main Still Picture streams that reach here hold 8-bit
		// samples, which the Main profile decodes.
		profile: VAProfile::VAProfileHEVCMain,
		coded,
		visible: (width, height),
		max_dpb_frames,
	})
}

/// Adds a slice's parameters and data to `picture`.
fn add_slice(
	picture: &mut Picture<crate::PictureNew, Handle>,
	param: &bindings::VASliceParameterBufferHEVC,
	data: &[u8],
) -> anyhow::Result<()> {
	picture.add_param(param)?;
	picture.add_bytes(bindings::VABufferType::VASliceDataBufferType, data)?;
	Ok(())
}

/// Describes a DPB picture to the driver, flagged with the part of the current
/// reference picture set it is in.
fn va_picture(entry: &DpbEntry<Handle>, rps: &RefPicSet) -> bindings::VAPictureHEVC {
	let pic = entry.0.borrow();
	let contains =
		|list: &[Option<DpbEntry<Handle>>]| list.iter().flatten().any(|other| Rc::ptr_eq(&other.0, &entry.0));

	let mut flags = 0;
	if matches!(pic.reference(), Reference::LongTerm) {
		flags |= VA_PICTURE_HEVC_LONG_TERM_REFERENCE;
	}
	if contains(&rps.st_curr_before) {
		flags |= VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE;
	} else if contains(&rps.st_curr_after) {
		flags |= VA_PICTURE_HEVC_RPS_ST_CURR_AFTER;
	} else if contains(&rps.lt_curr) {
		flags |= VA_PICTURE_HEVC_RPS_LT_CURR;
	}

	bindings::VAPictureHEVC {
		picture_id: entry.1.surface.id(),
		pic_order_cnt: pic.pic_order_cnt_val,
		flags,
		va_reserved: Default::default(),
	}
}

fn build_pic_param(
	pic: &PictureData,
	surface_id: crate::VASurfaceID,
	references: &[DpbEntry<Handle>],
	rps: &RefPicSet,
	sps: &Sps,
	pps: &Pps,
) -> bindings::VAPictureParameterBufferHEVC {
	let mut reference_frames = [bindings::VAPictureHEVC {
		picture_id: VA_INVALID_ID,
		pic_order_cnt: 0,
		flags: VA_PICTURE_HEVC_INVALID,
		va_reserved: Default::default(),
	}; MAX_VA_REFERENCES];
	for (slot, entry) in reference_frames.iter_mut().zip(references) {
		*slot = va_picture(entry, rps);
	}

	let pic_fields = {
		let mut bits = bindings::_VAPictureParameterBufferHEVC__bindgen_ty_1__bindgen_ty_1::default();
		bits.set_chroma_format_idc(u32::from(sps.chroma_format_idc));
		bits.set_separate_colour_plane_flag(u32::from(sps.separate_colour_plane_flag));
		bits.set_pcm_enabled_flag(u32::from(sps.pcm.is_some()));
		bits.set_scaling_list_enabled_flag(u32::from(sps.scaling_list_enabled));
		bits.set_transform_skip_enabled_flag(u32::from(pps.transform_skip_enabled_flag));
		bits.set_amp_enabled_flag(u32::from(sps.amp_enabled_flag));
		bits.set_strong_intra_smoothing_enabled_flag(u32::from(sps.strong_intra_smoothing_enabled_flag));
		bits.set_sign_data_hiding_enabled_flag(u32::from(pps.sign_data_hiding_enabled_flag));
		bits.set_constrained_intra_pred_flag(u32::from(pps.constrained_intra_pred_flag));
		bits.set_cu_qp_delta_enabled_flag(u32::from(pps.diff_cu_qp_delta_depth.is_some()));
		bits.set_weighted_pred_flag(u32::from(pps.weighted_pred_flag));
		bits.set_weighted_bipred_flag(u32::from(pps.weighted_bipred_flag));
		bits.set_transquant_bypass_enabled_flag(u32::from(pps.transquant_bypass_enabled_flag));
		bits.set_tiles_enabled_flag(u32::from(pps.tiles.is_some()));
		bits.set_entropy_coding_sync_enabled_flag(u32::from(pps.entropy_coding_sync_enabled_flag));
		bits.set_pps_loop_filter_across_slices_enabled_flag(u32::from(pps.loop_filter_across_slices_enabled_flag));
		bits.set_loop_filter_across_tiles_enabled_flag(u32::from(
			pps.tiles
				.as_ref()
				.is_none_or(|it| it.loop_filter_across_tiles_enabled_flag),
		));
		bits.set_pcm_loop_filter_disabled_flag(u32::from(
			sps.pcm.as_ref().is_some_and(|it| it.loop_filter_disabled_flag),
		));
		bits.set_NoPicReorderingFlag(0);
		bits.set_NoBiPredFlag(0);
		bindings::_VAPictureParameterBufferHEVC__bindgen_ty_1 { bits }
	};

	// RapPicFlag: BLA_W_LP through CRA_NUT, the IRAP pictures less the reserved types.
	let rap_pic_flag = (16..=21).contains(&pic.nalu_type);
	let slice_parsing_fields = {
		let mut bits = bindings::_VAPictureParameterBufferHEVC__bindgen_ty_2__bindgen_ty_1::default();
		bits.set_lists_modification_present_flag(u32::from(pps.lists_modification_present_flag));
		bits.set_long_term_ref_pics_present_flag(u32::from(sps.long_term_ref_pics.is_some()));
		bits.set_sps_temporal_mvp_enabled_flag(u32::from(sps.temporal_mvp_enabled_flag));
		bits.set_cabac_init_present_flag(u32::from(pps.cabac_init_present_flag));
		bits.set_output_flag_present_flag(u32::from(pps.output_flag_present_flag));
		bits.set_dependent_slice_segments_enabled_flag(u32::from(pps.dependent_slice_segments_enabled_flag));
		bits.set_pps_slice_chroma_qp_offsets_present_flag(u32::from(pps.slice_chroma_qp_offsets_present_flag));
		bits.set_sample_adaptive_offset_enabled_flag(u32::from(sps.sample_adaptive_offset_enabled_flag));
		bits.set_deblocking_filter_override_enabled_flag(u32::from(
			pps.deblocking_filter
				.as_ref()
				.is_some_and(|it| it.override_enabled_flag),
		));
		bits.set_pps_disable_deblocking_filter_flag(u32::from(
			pps.deblocking_filter.as_ref().is_some_and(|it| it.disabled_flag),
		));
		bits.set_slice_segment_header_extension_present_flag(u32::from(
			pps.slice_segment_header_extension_present_flag,
		));
		bits.set_RapPicFlag(u32::from(rap_pic_flag));
		bits.set_IdrPicFlag(u32::from(matches!(pic.nalu_type, 19 | 20)));
		bits.set_IntraPicFlag(u32::from((16..=23).contains(&pic.nalu_type)));
		bindings::_VAPictureParameterBufferHEVC__bindgen_ty_2 { bits }
	};

	bindings::VAPictureParameterBufferHEVC {
		CurrPic: va_current_picture(pic, surface_id),
		ReferenceFrames: reference_frames,
		pic_width_in_luma_samples: sps.pic_width_in_luma_samples,
		pic_height_in_luma_samples: sps.pic_height_in_luma_samples,
		pic_fields,
		sps_max_dec_pic_buffering_minus1: sps.max_dec_pic_buffering_minus1[usize::from(sps.max_sub_layers_minus1)],
		bit_depth_luma_minus8: sps.bit_depth_luma_minus8,
		bit_depth_chroma_minus8: sps.bit_depth_chroma_minus8,
		pcm_sample_bit_depth_luma_minus1: sps.pcm.as_ref().map_or(0, |it| it.sample_bit_depth_luma_minus1),
		pcm_sample_bit_depth_chroma_minus1: sps.pcm.as_ref().map_or(0, |it| it.sample_bit_depth_chroma_minus1),
		log2_min_luma_coding_block_size_minus3: sps.log2_min_luma_coding_block_size_minus3,
		log2_diff_max_min_luma_coding_block_size: sps.log2_diff_max_min_luma_coding_block_size,
		log2_min_transform_block_size_minus2: sps.log2_min_luma_transform_block_size_minus2,
		log2_diff_max_min_transform_block_size: sps.log2_diff_max_min_luma_transform_block_size,
		log2_min_pcm_luma_coding_block_size_minus3: sps
			.pcm
			.as_ref()
			.map_or(0, |it| it.log2_min_luma_coding_block_size_minus3),
		log2_diff_max_min_pcm_luma_coding_block_size: sps
			.pcm
			.as_ref()
			.map_or(0, |it| it.log2_diff_max_min_luma_coding_block_size),
		max_transform_hierarchy_depth_intra: sps.max_transform_hierarchy_depth_intra,
		max_transform_hierarchy_depth_inter: sps.max_transform_hierarchy_depth_inter,
		init_qp_minus26: pps.init_qp_minus26,
		diff_cu_qp_delta_depth: pps.diff_cu_qp_delta_depth.unwrap_or(0),
		pps_cb_qp_offset: pps.cb_qp_offset,
		pps_cr_qp_offset: pps.cr_qp_offset,
		log2_parallel_merge_level_minus2: pps.log2_parallel_merge_level_minus2,
		num_tile_columns_minus1: pps.tiles.as_ref().map_or(0, |it| it.columns_minus1),
		num_tile_rows_minus1: pps.tiles.as_ref().map_or(0, |it| it.rows_minus1),
		column_width_minus1: std::array::from_fn(|i| {
			pps.tiles.as_ref().map_or(
				if i == 0 {
					sps.pic_width_in_ctbs_y.saturating_sub(1) as u16
				} else {
					0
				},
				|it| it.column_width_minus1[i] as u16,
			)
		}),
		row_height_minus1: std::array::from_fn(|i| {
			pps.tiles.as_ref().map_or(
				if i == 0 {
					sps.pic_height_in_ctbs_y.saturating_sub(1) as u16
				} else {
					0
				},
				|it| it.row_height_minus1[i] as u16,
			)
		}),
		slice_parsing_fields,
		log2_max_pic_order_cnt_lsb_minus4: sps.log2_max_pic_order_cnt_lsb_minus4,
		num_short_term_ref_pic_sets: sps.short_term_ref_pic_set.len() as u8,
		num_long_term_ref_pic_sps: sps.long_term_ref_pics.as_ref().map_or(0, |it| it.count),
		num_ref_idx_l0_default_active_minus1: pps.num_ref_idx_l0_default_active_minus1,
		num_ref_idx_l1_default_active_minus1: pps.num_ref_idx_l1_default_active_minus1,
		pps_beta_offset_div2: pps.deblocking_filter.as_ref().map_or(0, |it| it.beta_offset_div2),
		pps_tc_offset_div2: pps.deblocking_filter.as_ref().map_or(0, |it| it.tc_offset_div2),
		num_extra_slice_header_bits: pps.num_extra_slice_header_bits,
		st_rps_bits: pic.short_term_ref_pic_set_size_bits,
		va_reserved: Default::default(),
	}
}

/// Describes the picture being decoded, which is in no reference picture set
/// of its own.
fn va_current_picture(pic: &PictureData, surface_id: crate::VASurfaceID) -> bindings::VAPictureHEVC {
	bindings::VAPictureHEVC {
		picture_id: surface_id,
		pic_order_cnt: pic.pic_order_cnt_val,
		flags: 0,
		va_reserved: Default::default(),
	}
}

/// The scaling lists a picture is dequantized with, or `None` for the flat
/// default the driver assumes without an IQ matrix (7.3.2.2.1, 7.3.2.3.1).
/// kodecs-h265 fills a PPS's lists in from its SPS's, and an SPS's from the
/// defaults, when they send none.
fn scaling_lists(sps: &Sps, pps: &Pps) -> Option<ScalingLists> {
	pps.scaling_lists(sps)
}

/// 6.5.3: the up-right diagonal scan of a `ROWS` by `ROWS` block, as raster
/// positions.
const fn up_right_diagonal<const N: usize, const ROWS: usize>() -> [usize; N] {
	let mut scan = [0; N];
	let mut i = 0;
	let mut x = 0i32;
	let mut y = 0i32;
	while i < N {
		while y >= 0 {
			if x < ROWS as i32 && y < ROWS as i32 {
				scan[i] = (x + ROWS as i32 * y) as usize;
				i += 1;
			}
			y -= 1;
			x += 1;
		}
		y = x;
		x = 0;
	}
	scan
}

const UP_RIGHT_DIAGONAL_4X4: [usize; 16] = up_right_diagonal::<16, 4>();
const UP_RIGHT_DIAGONAL_8X8: [usize; 64] = up_right_diagonal::<64, 8>();

/// Reorders a list coded in up-right diagonal scan into raster order, which is
/// how VA takes it.
fn raster<const N: usize>(list: &[u8; N], scan: &[usize; N]) -> [u8; N] {
	let mut out = [0; N];
	for (&value, &position) in list.iter().zip(scan) {
		out[position] = value;
	}
	out
}

fn build_iq_matrix(lists: &ScalingLists) -> bindings::VAIQMatrixBufferHEVC {
	// VA carries the 32x32 lists for luma only: matrixId 0 (intra) and 3
	// (inter) of the six the syntax indexes.
	bindings::VAIQMatrixBufferHEVC {
		ScalingList4x4: lists.scaling_list_4x4.map(|list| raster(&list, &UP_RIGHT_DIAGONAL_4X4)),
		ScalingList8x8: lists.scaling_list_8x8.map(|list| raster(&list, &UP_RIGHT_DIAGONAL_8X8)),
		ScalingList16x16: lists
			.scaling_list_16x16
			.map(|list| raster(&list, &UP_RIGHT_DIAGONAL_8X8)),
		ScalingList32x32: [0, 3].map(|id| raster(&lists.scaling_list_32x32[id], &UP_RIGHT_DIAGONAL_8X8)),
		ScalingListDC16x16: lists.scaling_list_dc_coef_minus8_16x16.map(|dc| (dc + 8) as u8),
		ScalingListDC32x32: [0, 3].map(|id| (lists.scaling_list_dc_coef_minus8_32x32[id] + 8) as u8),
		va_reserved: Default::default(),
	}
}

/// Maps a slice's reference list onto indices into the picture parameters'
/// reference frames, the way VA takes it.
fn va_ref_pic_list(list: &[Option<DpbEntry<Handle>>], references: &[DpbEntry<Handle>]) -> [u8; MAX_VA_REFERENCES] {
	let mut indices = [0xff; MAX_VA_REFERENCES];
	for (index, entry) in indices.iter_mut().zip(list) {
		if let Some(entry) = entry {
			if let Some(position) = references
				.iter()
				.position(|reference| Rc::ptr_eq(&reference.0, &entry.0))
			{
				*index = position as u8;
			}
		}
	}
	indices
}

fn build_slice_param(
	slice: &Slice,
	sps: &Sps,
	list0: &[Option<DpbEntry<Handle>>],
	list1: &[Option<DpbEntry<Handle>>],
	references: &[DpbEntry<Handle>],
) -> anyhow::Result<bindings::VASliceParameterBufferHEVC> {
	let hdr = &slice.header;

	let long_slice_flags = {
		let mut bits = bindings::_VASliceParameterBufferHEVC__bindgen_ty_1__bindgen_ty_1::default();
		bits.set_LastSliceOfPic(0);
		bits.set_dependent_slice_segment_flag(u32::from(hdr.dependent_slice_segment_flag));
		bits.set_slice_type(match hdr.type_ {
			SliceType::B => 0,
			SliceType::P => 1,
			SliceType::I => 2,
		});
		bits.set_color_plane_id(u32::from(hdr.colour_plane_id));
		bits.set_slice_sao_luma_flag(u32::from(hdr.sao_luma_flag));
		bits.set_slice_sao_chroma_flag(u32::from(hdr.sao_chroma_flag));
		bits.set_mvd_l1_zero_flag(u32::from(hdr.mvd_l1_zero_flag));
		bits.set_cabac_init_flag(u32::from(hdr.cabac_init_flag));
		bits.set_slice_temporal_mvp_enabled_flag(u32::from(hdr.temporal_mvp_enabled_flag));
		bits.set_slice_deblocking_filter_disabled_flag(u32::from(hdr.deblocking_filter_disabled_flag));
		bits.set_collocated_from_l0_flag(u32::from(hdr.collocated_from_l0_flag));
		bits.set_slice_loop_filter_across_slices_enabled_flag(u32::from(hdr.loop_filter_across_slices_enabled_flag));
		bindings::_VASliceParameterBufferHEVC__bindgen_ty_1 { fields: bits }
	};

	let collocated_ref_idx = if hdr.temporal_mvp_enabled_flag {
		hdr.collocated_ref_idx
	} else {
		0xff
	};

	// 7-56: VA takes the derived chroma offsets, not the deltas the slice codes.
	let pwt = &hdr.pred_weight_table;
	let half_range = sps.wp_offset_half_range_c as i32;
	let chroma_offset = |delta_weight: i8, delta_offset: i32| {
		let weight = (1 << pwt.chroma_log2_weight_denom) + i32::from(delta_weight);
		let offset = half_range + delta_offset - ((half_range * weight) >> pwt.chroma_log2_weight_denom);
		offset.clamp(-half_range, half_range - 1) as i8
	};
	let b = matches!(hdr.type_, SliceType::B);
	let mut chroma_offset_l0 = [[0; 2]; MAX_VA_REFERENCES];
	let mut chroma_offset_l1 = [[0; 2]; MAX_VA_REFERENCES];
	for i in 0..MAX_VA_REFERENCES {
		for j in 0..2 {
			chroma_offset_l0[i][j] = chroma_offset(pwt.delta_chroma_weight_l0[i][j], pwt.delta_chroma_offset_l0[i][j]);
			if b {
				chroma_offset_l1[i][j] =
					chroma_offset(pwt.delta_chroma_weight_l1[i][j], pwt.delta_chroma_offset_l1[i][j]);
			}
		}
	}
	// An 8-bit picture's luma offsets lie in -128..=127 (7.4.7.3); VA holds no more.
	let luma_offset = |offsets: [i16; MAX_VA_REFERENCES]| -> anyhow::Result<[i8; MAX_VA_REFERENCES]> {
		let mut out = [0; MAX_VA_REFERENCES];
		for (out, offset) in out.iter_mut().zip(offsets) {
			*out = i8::try_from(offset).context("luma offset out of range for a VA slice")?;
		}
		Ok(out)
	};
	let (delta_luma_weight_l1, luma_offset_l1, delta_chroma_weight_l1) = if b {
		(
			pwt.delta_luma_weight_l1,
			luma_offset(pwt.luma_offset_l1)?,
			pwt.delta_chroma_weight_l1,
		)
	} else {
		Default::default()
	};

	Ok(bindings::VASliceParameterBufferHEVC {
		slice_data_size: u32::try_from(slice.nalu.data().len()).context("slice NAL unit too large")?,
		slice_data_offset: 0,
		slice_data_flag: VA_SLICE_DATA_FLAG_ALL,
		slice_data_byte_offset: hdr.header_bit_size / 8,
		slice_segment_address: hdr.segment_address,
		RefPicList: [va_ref_pic_list(list0, references), va_ref_pic_list(list1, references)],
		LongSliceFlags: long_slice_flags,
		collocated_ref_idx,
		num_ref_idx_l0_active_minus1: hdr.num_ref_idx_l0_active_minus1,
		num_ref_idx_l1_active_minus1: hdr.num_ref_idx_l1_active_minus1,
		slice_qp_delta: hdr.qp_delta,
		slice_cb_qp_offset: hdr.cb_qp_offset,
		slice_cr_qp_offset: hdr.cr_qp_offset,
		slice_beta_offset_div2: hdr.beta_offset_div2,
		slice_tc_offset_div2: hdr.tc_offset_div2,
		luma_log2_weight_denom: pwt.luma_log2_weight_denom,
		delta_chroma_log2_weight_denom: pwt.delta_chroma_log2_weight_denom,
		delta_luma_weight_l0: pwt.delta_luma_weight_l0,
		luma_offset_l0: luma_offset(pwt.luma_offset_l0)?,
		delta_chroma_weight_l0: pwt.delta_chroma_weight_l0,
		ChromaOffsetL0: chroma_offset_l0,
		delta_luma_weight_l1,
		luma_offset_l1,
		delta_chroma_weight_l1,
		ChromaOffsetL1: chroma_offset_l1,
		five_minus_max_num_merge_cand: hdr.five_minus_max_num_merge_cand,
		num_entry_point_offsets: u16::try_from(hdr.num_entry_point_offsets)
			.context("too many entry points for a VA slice")?,
		entry_offset_to_subset_array: 0,
		slice_data_num_emu_prevn_bytes: u16::try_from(hdr.n_emulation_prevention_bytes)
			.context("too many emulation prevention bytes for a VA slice")?,
		va_reserved: Default::default(),
	})
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_damaged_parameter_set_header_fails_but_other_units_skip() {
		// nuh_temporal_id_plus1 0 makes a header invalid.
		let unit = |header: [u8; 2]| [&[0, 0, 0, 1][..], &header, &[0x50]].concat();
		let sei = unit([0x4e, 0x00]);
		let pps = unit([0x44, 0x00]);
		let good = unit([0x44, 0x01]);

		let stream = [sei.clone(), good.clone(), vec![0, 0, 1]].concat();
		let ok: Vec<_> = nalus(&stream).unwrap().collect::<Result<_, _>>().unwrap();
		assert_eq!(ok.len(), 1);
		assert_eq!(ok[0].kind(), 34);

		assert!(nalus(&[good.clone(), pps, sei].concat())
			.unwrap()
			.any(|nalu| nalu.is_err()));
		// forbidden_zero_bit must not hide the NAL type of a damaged PPS or slice.
		for kind in [34, 1, 20] {
			let damaged = unit([0x80 | (kind << 1), 1]);
			assert!(matches!(nalus(&damaged).unwrap().next(), Some(Err((k, _))) if k == kind));
		}

		// An enhancement layer's (nuh_layer_id 1) damaged PPS is skipped with its layer.
		let layered = unit([0x44, 0x08]);
		assert_eq!(
			nalus(&[layered, good].concat())
				.unwrap()
				.collect::<Result<Vec<_>, _>>()
				.unwrap()
				.len(),
			1
		);
	}

	/// An SPS this decoder takes: Main, 8-bit 4:2:0, 64x64.
	fn main_sps() -> Sps {
		let nalu = nalus(test::STREAM)
			.unwrap()
			.flatten()
			.find(|nalu| nalu.kind() == 33)
			.unwrap();
		Sps::parse(&nalu).unwrap()
	}

	#[test]
	fn a_field_coded_sequence_is_rejected() {
		assert!(format(&main_sps()).is_ok());

		let mut sps = main_sps();
		let mut vui = sps.vui.clone().expect("fixture carries VUI");
		vui.field_seq_flag = true;
		sps.vui = Some(vui);
		let err = format(&sps).expect_err("a field-coded sequence decoded as frames");
		assert!(err.to_string().contains("interlaced"), "{err}");
	}

	/// A trailing picture whose slice_pic_order_cnt_lsb is `lsb`, after a
	/// prevTid0Pic at `prev_msb` and `prev_lsb`, with MaxPicOrderCntLsb 256.
	fn trailing_poc(prev_msb: i32, prev_lsb: i32, lsb: u16) -> Option<i32> {
		let mut parser = Parser::new(MAX_ACCESS_UNIT_BYTES);
		let mut units = kodecs_h265::Units::new(test::STREAM);
		let (nalu, mut header) = loop {
			let nalu = units.next(MAX_ACCESS_UNIT_BYTES).unwrap().unwrap();
			match nalu.kind() {
				33 => {
					parser.parse_sps(&nalu).unwrap();
				}
				34 => {
					parser.parse_pps(&nalu).unwrap();
				}
				kind if kind <= 9 => {
					break (nalu, parser.parse_slice(&nalu).unwrap());
				}
				_ => {}
			}
		};
		header.pic_order_cnt_lsb = lsb;
		kodecs_h265::PocTracker::seeded(false, false, Some((i64::from(prev_msb), i64::from(prev_lsb))))
			.derive(&nalu, &header, 4)
			.ok()
			.map(|(poc, _)| i32::try_from(poc.pic_order_cnt).unwrap())
	}

	/// 8.3.1: the lsb wrapping either way moves the msb a whole cycle, and an
	/// msb pushed past the `i32` range fails the picture instead of overflowing.
	#[test]
	fn the_picture_order_count_wraps_and_never_overflows() {
		assert_eq!(trailing_poc(0, 250, 2), Some(256 + 2));
		assert_eq!(trailing_poc(512, 2, 250), Some(256 + 250));
		assert_eq!(trailing_poc(i32::MAX - 255, 250, 2), None);
		assert_eq!(trailing_poc(i32::MIN, 2, 250), None);
		// The msb fits but adding the lsb does not.
		assert_eq!(trailing_poc(i32::MAX - 100, 100, 200), None);
	}

	#[test]
	fn the_diagonal_scan_matches_the_specification() {
		// 6.5.3, worked by hand for a 4x4 block.
		assert_eq!(
			UP_RIGHT_DIAGONAL_4X4,
			[0, 4, 1, 8, 5, 2, 12, 9, 6, 3, 13, 10, 7, 14, 11, 15]
		);
		let mut sorted = UP_RIGHT_DIAGONAL_8X8;
		sorted.sort_unstable();
		assert_eq!(
			sorted,
			std::array::from_fn(|i| i),
			"the 8x8 scan visits each position once"
		);
	}
}
