//! [`Decoder`]: access units in, pictures out in output order.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use super::{CodingTreeUnit, Filter, Frame, Inter, Picture, Reconstruction, References, SliceData};
use crate::dpb::{self, Dpb, Entry, MAX_FRAMES, RefPicSet};
use crate::{Nalu, ParseError, Parser, PocTracker, Pps, Rect, SliceHeader, Sps, Unit, Units};

/// The largest NAL unit a [`Decoder`] takes: far more than any picture of level 6.2 needs.
pub(super) const MAX_NAL_BYTES: usize = 1 << 26;

/// Why a [`Decoder`] refuses a stream, or lost a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeError {
	/// The syntax is malformed or over a budget.
	Parse(ParseError),
	/// The stream needs something outside of the decoder's scope.
	Unsupported(&'static str),
	/// The decoded picture buffer lacks a reference picture, or can't hold what the stream asks.
	Dpb(dpb::Error),
	/// The access unit ended before all of its picture came.
	Incomplete,
}

impl fmt::Display for DecodeError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Parse(error) => error.fmt(f),
			Self::Unsupported(what) => write!(f, "unsupported {what}"),
			Self::Dpb(error) => error.fmt(f),
			Self::Incomplete => f.write_str("incomplete H.265 picture"),
		}
	}
}

impl std::error::Error for DecodeError {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::Parse(error) => Some(error),
			Self::Dpb(error) => Some(error),
			Self::Unsupported(_) | Self::Incomplete => None,
		}
	}
}

impl From<ParseError> for DecodeError {
	fn from(error: ParseError) -> Self {
		match error {
			ParseError::Unsupported(what) => Self::Unsupported(what),
			error => Self::Parse(error),
		}
	}
}

impl From<dpb::Error> for DecodeError {
	fn from(error: dpb::Error) -> Self {
		Self::Dpb(error)
	}
}

/// What came of an access unit that [`Decoder::decode_access_unit`] took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[must_use = "a lost picture is only reported here"]
pub struct AccessUnit {
	/// Whether the unit held slices, and so a picture, rather than only parameter sets or the
	/// like.
	pub picture: bool,
	/// Why the unit's picture is lost, if it is: it never comes out. A leading picture that is left out because the picture it
	/// follows doesn't start the stream, or was lost, isn't lost itself.
	pub lost: Option<DecodeError>,
}

/// A borrowed plane of 8-bit samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneRef<'a> {
	/// The samples, from the first shown sample to the last. A plane from
	/// [`DecodedPicture::planes`] has `(height - 1) * stride + width` bytes: the last row ends
	/// after `width` samples, and bytes between `width` and `stride` on earlier rows are
	/// unspecified padding.
	pub data: &'a [u8],
	/// How far apart rows start, in bytes.
	pub stride: usize,
	/// How many samples each row shows.
	pub width: usize,
	/// How many rows there are.
	pub height: usize,
}

impl<'a> PlaneRef<'a> {
	/// Its rows, each of `width` samples.
	///
	/// Stops early without panicking if `data` is shorter than `(height - 1) * stride + width` or
	/// if row offset arithmetic overflows.
	///
	/// ```
	/// use kodecs_h265::PlaneRef;
	///
	/// // Two 3-sample rows with stride 4; the last row needs no trailing padding byte.
	/// let data = [1, 2, 3, 99, 4, 5, 6];
	/// let plane = PlaneRef { data: &data, stride: 4, width: 3, height: 2 };
	/// let rows: Vec<&[u8]> = plane.rows().collect();
	/// assert_eq!(rows, [&[1, 2, 3][..], &[4, 5, 6][..]]);
	/// ```
	pub fn rows(self) -> impl Iterator<Item = &'a [u8]> {
		(0..self.height).map_while(move |row| {
			let start = row.checked_mul(self.stride)?;
			let end = start.checked_add(self.width)?;
			self.data.get(start..end)
		})
	}
}

/// The three planes of a 4:2:0 picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Yuv420<'a> {
	/// Luma.
	pub y: PlaneRef<'a>,
	/// Blue-difference chroma.
	pub cb: PlaneRef<'a>,
	/// Red-difference chroma.
	pub cr: PlaneRef<'a>,
}

/// A decoded picture, whose samples the decoder shares while it predicts others from them. Cloning it copies none.
#[derive(Clone)]
pub struct DecodedPicture {
	frame: Arc<Frame>,
	/// The part of the frame that is shown (7.4.3.2.1).
	shown: Rect,
	tag: u64,
}

impl fmt::Debug for DecodedPicture {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("DecodedPicture")
			.field("width", &self.width())
			.field("height", &self.height())
			.field("tag", &self.tag)
			.finish_non_exhaustive()
	}
}

impl DecodedPicture {
	/// How many luma samples wide it is, inside the conformance window.
	pub fn width(&self) -> usize {
		(self.shown.max.x - self.shown.min.x) as usize
	}

	/// How many luma samples high it is, inside the conformance window.
	pub fn height(&self) -> usize {
		(self.shown.max.y - self.shown.min.y) as usize
	}

	/// The tag of its access unit.
	pub fn tag(&self) -> u64 {
		self.tag
	}

	/// Its samples, inside the conformance window.
	pub fn planes(&self) -> Yuv420<'_> {
		let plane = |component: u8| {
			let shift = u32::from(component != 0);
			let (width, height) = (self.width() >> shift, self.height() >> shift);
			let (left, top) = (
				(self.shown.min.x >> shift) as usize,
				(self.shown.min.y >> shift) as usize,
			);
			let (origin, stride) = self.frame.layout(component != 0);
			let start = origin + top * stride + left;
			PlaneRef {
				data: &self.frame.plane(component)[start..start + (height - 1) * stride + width],
				stride,
				width,
				height,
			}
		};
		Yuv420 {
			y: plane(0),
			cb: plane(1),
			cr: plane(2),
		}
	}
}

/// What every slice segment of a picture has in common with its first (7.4.2.2 and 7.4.7.1).
struct Identity {
	nalu_type: u8,
	temporal_id: u8,
	sps: Arc<Sps>,
	pps: Arc<Pps>,
	header: SliceHeader,
}

impl Identity {
	/// Refuses a segment of another picture, saying what differs.
	fn check(&self, nalu: &Nalu<'_>, header: &SliceHeader, sps: &Arc<Sps>, pps: &Arc<Pps>) -> Result<(), ParseError> {
		let first = &self.header;
		let same = |same: bool, what: &'static str| if same { Ok(()) } else { Err(ParseError::Invalid(what)) };
		same(nalu.kind() == self.nalu_type, "nal_unit_type")?;
		same(nalu.temporal_id() == self.temporal_id, "nuh_temporal_id_plus1")?;
		same(
			header.pic_parameter_set_id == first.pic_parameter_set_id,
			"slice_pic_parameter_set_id",
		)?;
		// Repeating a parameter set changes nothing, but one of the same id can say something else.
		same(
			Arc::ptr_eq(sps, &self.sps) || *sps == self.sps,
			"seq_parameter_set_rbsp",
		)?;
		same(
			Arc::ptr_eq(pps, &self.pps) || *pps == self.pps,
			"pic_parameter_set_rbsp",
		)?;
		same(
			header.no_output_of_prior_pics_flag == first.no_output_of_prior_pics_flag,
			"no_output_of_prior_pics_flag",
		)?;
		if header.dependent_slice_segment_flag {
			// The rest is that of the independent segment before it.
			return Ok(());
		}
		same(header.pic_output_flag == first.pic_output_flag, "pic_output_flag")?;
		same(
			header.pic_order_cnt_lsb == first.pic_order_cnt_lsb,
			"slice_pic_order_cnt_lsb",
		)?;
		let (set, wanted) = (&header.short_term_ref_pic_set, &first.short_term_ref_pic_set);
		same(
			header.short_term_ref_pic_set_sps_flag == first.short_term_ref_pic_set_sps_flag
				&& header.short_term_ref_pic_set_idx == first.short_term_ref_pic_set_idx
				&& header.curr_rps_idx == first.curr_rps_idx
				// How each segment writes the set may differ, but not the pictures in it.
				&& set.num_negative_pics == wanted.num_negative_pics
				&& set.num_positive_pics == wanted.num_positive_pics
				&& set.used_by_curr_pic_s0 == wanted.used_by_curr_pic_s0
				&& set.used_by_curr_pic_s1 == wanted.used_by_curr_pic_s1
				&& set.delta_poc_s0 == wanted.delta_poc_s0
				&& set.delta_poc_s1 == wanted.delta_poc_s1,
			"short_term_ref_pic_set",
		)?;
		same(
			header.num_long_term_sps == first.num_long_term_sps
				&& header.num_long_term_pics == first.num_long_term_pics
				&& header.poc_lsb_lt == first.poc_lsb_lt
				&& header.used_by_curr_pic_lt == first.used_by_curr_pic_lt
				&& header.delta_poc_msb_present_flag == first.delta_poc_msb_present_flag
				&& header.delta_poc_msb_cycle_lt == first.delta_poc_msb_cycle_lt,
			"long_term_ref_pics",
		)?;
		same(
			header.temporal_mvp_enabled_flag == first.temporal_mvp_enabled_flag,
			"slice_temporal_mvp_enabled_flag",
		)
	}
}

/// How far an access unit is.
struct Progress {
	tag: u64,
	/// Whether it held slices.
	picture: bool,
	/// Whether it held an IRAP picture that the picture buffer doesn't have.
	irap: bool,
	/// Whether its slices are of a leading picture that is left out.
	skipped: bool,
	/// Whether its sequence ended, so that no slice may follow.
	ended: bool,
	current: Option<Current>,
	/// Why its picture is lost.
	lost: Option<DecodeError>,
	/// What is wrong with more than its picture.
	failed: Option<DecodeError>,
}

impl Progress {
	/// Drops the picture for an error that is about more than it, of which the first counts.
	fn fail(&mut self, error: impl Into<DecodeError>) {
		self.failed.get_or_insert(error.into());
		self.current = None;
	}
}

/// The picture of the access unit that is being decoded.
struct Current {
	identity: Identity,
	described: dpb::Picture,
	sets: RefPicSet,
	/// What the current slice predicts from, once there is one.
	references: Option<References>,
	shown: Rect,
	tag: u64,
}

/// Reused across pictures on the same grid, including after a lost or incomplete picture.
struct Buffers {
	picture: Picture,
	inter: Inter,
	reconstruction: Reconstruction,
	filter: Filter,
	unit: CodingTreeUnit,
	/// The back is the current picture. Other entries may still be in the DPB, waiting
	/// for output or held by the caller. Only an exclusive Arc is writable.
	frames: VecDeque<Arc<Frame>>,
}

impl Buffers {
	fn new(sps: &Sps, pps: &Pps) -> Result<Self, ParseError> {
		let picture = Picture::new(sps, pps)?;
		Ok(Self {
			inter: Inter::new(&picture)?,
			reconstruction: Reconstruction::new(sps, pps)?,
			filter: Filter::new(&picture)?,
			unit: CodingTreeUnit::new()?,
			picture,
			frames: VecDeque::new(),
		})
	}

	/// Start from an empty picture even when only the parameter sets changed.
	fn restart(&mut self, sps: &Sps, pps: &Pps) -> Result<bool, ParseError> {
		if !self.picture.0.restart(sps.clone(), pps.clone())? {
			return Ok(false);
		}
		self.inter.0.restart();
		self.reconstruction.0.restart(sps.clone(), pps.clone());
		self.filter.0.restart(&self.picture.0);
		Ok(true)
	}

	fn acquire(&mut self, count: i32) -> Result<(), ParseError> {
		if let Some((index, frame)) = self
			.frames
			.iter_mut()
			.enumerate()
			.find_map(|(i, frame)| Arc::get_mut(frame).map(|frame| (i, frame)))
		{
			frame.0.restart(count);
			self.frames.swap(index, self.frames.len() - 1);
		} else {
			let frame = Frame::new(&self.picture, count)?;
			// Room for the DPB plus the picture being shown and the one being decoded.
			// An application keeping more pictures must not grow the pool without bound.
			if self.frames.len() == MAX_FRAMES + 2 {
				self.frames.pop_front();
			}
			self.frames.try_reserve(1).map_err(|_| ParseError::OutOfMemory)?;
			self.frames.push_back(Arc::new(frame));
		}
		Ok(())
	}
}

/// An H.265 decoder for progressive 8-bit 4:2:0 streams of the Main profile, up to level 6.2.
///
/// Feed it a stream in decoding order, one access unit at a time. After each, take the pictures ready for output with
/// [`next_picture`](Self::next_picture) until it returns `None`. [`flush`](Self::flush) releases the rest at the end of the
/// stream.
///
/// ```
/// use kodecs_h265::{Decoder, Units, au_boundary};
///
/// let bytes = std::fs::read("tests/data/main_64x64_bframes_10f.h265")?;
/// let mut decoder = Decoder::new();
/// let (mut access_unit, mut has_slice, mut pictures) = (Vec::new(), false, 0);
/// let mut decode = |access_unit: &[u8]| {
///     let unit = decoder.decode_access_unit(access_unit, 0)?;
///     assert_eq!(unit.lost, None);
///     while let Some(picture) = decoder.next_picture() {
///         assert_eq!(picture.planes().y.rows().count(), 64);
///         pictures += 1;
///     }
///     Ok::<_, kodecs_h265::DecodeError>(())
/// };
/// let mut units = Units::new(&bytes);
/// while let Some(nalu) = units.next(bytes.len())? {
///     let (starts, is_slice) = au_boundary(nalu.data())?;
///     if starts && has_slice {
///         decode(&access_unit)?;
///         access_unit.clear();
///         has_slice = false;
///     }
///     has_slice |= is_slice;
///     access_unit.extend([0, 0, 1]);
///     access_unit.extend(nalu.data());
/// }
/// decode(&access_unit)?;
/// decoder.flush();
/// while decoder.next_picture().is_some() {
///     pictures += 1;
/// }
/// assert_eq!(pictures, 10);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Nothing is concealed. A picture that is damaged, or that predicts from one that isn't there, is lost, and so are those
/// predicted from it. The leading pictures that can't be decoded after joining a stream at a CRA picture are left out without
/// being lost, as 8.1.3 says. So are those that follow an IRAP picture that is lost, which also ends prediction from any picture
/// before it.
pub struct Decoder {
	parser: Parser,
	tracker: PocTracker,
	dpb: Dpb<DecodedPicture>,
	buffers: Option<Box<Buffers>>,
	/// Why the last IRAP picture was refused, if it is outside of the decoder's scope. So are its leading pictures.
	refused: Option<DecodeError>,
	/// Pictures ready for output, in order.
	out: VecDeque<DecodedPicture>,
	/// The picture that [`next_picture`](Self::next_picture) last returned.
	shown: Option<DecodedPicture>,
}

impl fmt::Debug for Decoder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Decoder").finish_non_exhaustive()
	}
}

impl Decoder {
	/// Starts without any parameter sets or pictures.
	pub fn new() -> Self {
		Self {
			parser: Parser::new(MAX_NAL_BYTES),
			tracker: PocTracker::new(),
			dpb: Dpb::new(),
			buffers: None,
			refused: None,
			out: VecDeque::new(),
			shown: None,
		}
	}

	/// Decodes one access unit: the Annex B NAL units of a single picture, whose [`DecodedPicture::tag`] is `tag`, with the
	/// parameter sets before it and an end of sequence after it.
	///
	/// The picture comes out, now or once the stream's reordering allows, or is reported [lost](AccessUnit::lost).
	///
	/// # Errors
	///
	/// An error is about more than the picture: a parameter set is damaged, the bytes aren't one Annex B access unit, or the
	/// stream is outside of the decoder's scope, which is [`DecodeError::Unsupported`]. The picture never comes out then, but
	/// for one that was already complete. The unit's other parameter sets still count, so repeating them is enough to recover.
	pub fn decode_access_unit(&mut self, annex_b: &[u8], tag: u64) -> Result<AccessUnit, DecodeError> {
		// A start code opens the unit, with any zero bytes before it (B.1.1).
		if !matches!(annex_b.iter().position(|&byte| byte != 0), Some(at @ 2..) if annex_b[at] == 1) {
			return Err(ParseError::Invalid("annex_b_start_code").into());
		}
		let mut unit = Progress {
			tag,
			picture: false,
			irap: false,
			skipped: false,
			ended: false,
			current: None,
			lost: None,
			failed: None,
		};
		let mut units = Units::new(annex_b);
		let mut checkpoint = None;
		loop {
			match units.next(MAX_NAL_BYTES) {
				Ok(Some(nalu)) => {
					// Only a later segment can run out of memory after start. Remember
					// the references and output position if another NAL can follow.
					if !unit.picture && nalu.layer() == 0 && nalu.is_slice() && !nalu.is_irap() && units.left() != 0 {
						checkpoint = Some((self.dpb.checkpoint(), self.out.len()));
					}
					self.nalu(nalu, &mut unit);
					if unit.lost == Some(DecodeError::Parse(ParseError::OutOfMemory))
						&& let Some((dpb, queued)) = checkpoint.take()
					{
						self.dpb.restore(dpb);
						self.out.truncate(queued);
					}
				}
				Ok(None) => break,
				Err(error) => {
					unit.fail(error);
					break;
				}
			}
		}
		self.finish(&mut unit);
		match unit.failed {
			Some(error) => Err(error),
			None => Ok(AccessUnit {
				picture: unit.picture,
				lost: unit.lost,
			}),
		}
	}

	/// Takes the next NAL unit of an access unit.
	fn nalu(&mut self, nalu: Nalu<'_>, unit: &mut Progress) {
		let kind = nalu.kind();
		// Higher layers are of extensions (F.8.1.1), and nothing here depends on a VPS, so one that is damaged doesn't matter.
		if nalu.layer() != 0 || kind == 32 {
			return;
		}
		if !nalu.is_slice() {
			let raw_bytes = nalu.data().len();
			match self.parser.parse_unit(nalu, raw_bytes) {
				Ok(Unit::EndOfSequence { .. }) => {
					self.finish(unit);
					unit.ended = true;
					self.tracker.end_of_sequence();
				}
				Ok(Unit::EndOfBitstream { .. }) => {
					self.finish(unit);
					unit.ended = true;
					self.tracker.end_of_bitstream();
				}
				Ok(_) => {}
				// What was decoded so far doesn't depend on it.
				Err(error) => {
					unit.failed.get_or_insert(error.into());
				}
			}
			return;
		}
		unit.picture = true;
		if unit.ended {
			// It is of another picture, which the tag isn't of.
			unit.irap |= nalu.is_irap();
			unit.fail(ParseError::Invalid("slice segment after the end of its sequence"));
			return;
		}
		// Only a whole picture is left out: one that already started has no such segment.
		if unit.current.is_none() && unit.lost.is_none() && self.dpb.should_skip_rasl(kind) {
			match self.refused {
				Some(error) => unit.fail(error),
				None => unit.skipped = true,
			}
			return;
		}
		unit.irap |= nalu.is_irap();
		// The slices may be of a parameter set that is damaged, rather than the one before it.
		if unit.lost.is_some() || unit.failed.is_some() {
			unit.current = None;
			return;
		}
		let decoded = if unit.skipped {
			Err(ParseError::Invalid("nal_unit_type").into())
		} else {
			self.slice(nalu, &mut unit.current, unit.tag)
		};
		match decoded {
			Ok(()) => {}
			Err(error @ DecodeError::Unsupported(_)) => unit.fail(error),
			Err(error) => {
				unit.lost = Some(error);
				unit.current = None;
			}
		}
	}

	/// Decodes a slice segment.
	fn slice(&mut self, nalu: Nalu<'_>, current: &mut Option<Current>, tag: u64) -> Result<(), DecodeError> {
		let raw_bytes = nalu.data().len();
		let Unit::Slice { nalu, header, sps, pps } = self.parser.parse_unit(nalu, raw_bytes)? else {
			return Err(ParseError::Invalid("nal_unit_type").into());
		};
		let (current, data) = match current {
			Some(_) if header.first_slice_segment_in_pic_flag => {
				return Err(ParseError::Invalid("first_slice_segment_in_pic_flag").into());
			}
			Some(current) => {
				current.identity.check(&nalu, &header, &sps, &pps)?;
				(current, SliceData::new(&nalu, &header)?)
			}
			None if header.first_slice_segment_in_pic_flag => {
				let (picture, data) = self.start(&nalu, header.clone(), sps, pps, tag)?;
				(current.insert(picture), data)
			}
			None => return Err(DecodeError::Incomplete),
		};
		let Current {
			described,
			sets,
			references,
			..
		} = current;
		let Buffers {
			picture,
			inter,
			reconstruction,
			filter,
			unit,
			frames,
		} = self.buffers.as_deref_mut().ok_or(DecodeError::Incomplete)?;
		let frame = frames
			.back_mut()
			.and_then(Arc::get_mut)
			.ok_or(DecodeError::Incomplete)?;
		if !header.dependent_slice_segment_flag {
			let lists = self.dpb.lists(sets, &header)?.map(|list| {
				let shared = |entry: Entry<DecodedPicture>| Entry {
					slot: entry.slot,
					poc: entry.poc,
					reference: entry.reference,
					handle: entry.handle.frame,
				};
				list.into_iter().map(|entry| entry.map(shared)).collect()
			});
			*references = Some(References::new(picture, &header, described.pic_order_cnt_val, lists)?);
		}
		let references = references.as_ref().ok_or(DecodeError::Incomplete)?;
		let mut segment = picture.segment(&data)?;
		while segment.read(unit)? {
			inter.predict(references, unit, frame)?;
			reconstruction.unit(unit, frame)?;
			filter.unit(references, inter, unit)?;
		}
		Ok(())
	}

	/// Starts the picture of its first slice segment, which updates the picture buffer (C.5.2.2).
	fn start(
		&mut self,
		nalu: &Nalu<'_>,
		header: SliceHeader,
		sps: Arc<Sps>,
		pps: Arc<Pps>,
		tag: u64,
	) -> Result<(Current, SliceData), DecodeError> {
		let (poc, update) = self
			.tracker
			.derive(nalu, &header, sps.log2_max_pic_order_cnt_lsb_minus4)?;
		let count = i32::try_from(poc.pic_order_cnt).map_err(|_| ParseError::Invalid("PicOrderCntVal"))?;
		// Acquire the first segment and every picture buffer before C.5.2.2 can
		// release a reference or output a picture. A lost picture still advances POC.
		self.allocate(&sps, &pps, count).inspect_err(|error| {
			if *error == ParseError::OutOfMemory {
				self.tracker.commit(update);
			}
		})?;
		let data = SliceData::new(nalu, &header);
		if let Err(error @ ParseError::OutOfMemory) = data {
			self.tracker.commit(update);
			return Err(error.into());
		}
		// A malformed payload still has a valid slice header. Apply its normal
		// reference and POC transitions before reporting the lost picture.
		if nalu.is_irap() {
			self.dpb.configure(MAX_FRAMES, &sps)?;
		}
		let described = dpb::Picture {
			nalu_type: nalu.kind(),
			no_rasl_output_flag: poc.no_rasl_output_flag,
			pic_order_cnt_val: count,
			no_output_of_prior_pics_flag: poc.no_output_of_prior_pics_flag,
			pic_output_flag: header.pic_output_flag,
			short_term_ref_pic_set_size_bits: 0,
		};
		let (sets, prior) = self.dpb.prepare_picture(described, poc, &header, &sps)?;
		self.out.extend(prior.into_iter().map(|entry| entry.handle));
		// The counts of later pictures follow this one's even if it is lost.
		self.tracker.commit(update);
		Ok((
			Current {
				described,
				sets,
				references: None,
				shown: sps.visible_rectangle(),
				tag,
				identity: Identity {
					nalu_type: nalu.kind(),
					temporal_id: nalu.temporal_id(),
					sps,
					pps,
					header,
				},
			},
			data?,
		))
	}

	fn allocate(&mut self, sps: &Sps, pps: &Pps, count: i32) -> Result<(), ParseError> {
		if let Some(buffers) = &mut self.buffers
			&& buffers.restart(sps, pps)?
		{
			buffers.acquire(count)?;
		} else {
			// Free incompatible storage first, so even a retry after OOM does
			// not require two grids to fit at once. Live output and DPB frames
			// have their own handles.
			self.buffers = None;
			let mut buffers = Box::new(Buffers::new(sps, pps)?);
			buffers.acquire(count)?;
			self.buffers = Some(buffers);
		}
		Ok(())
	}

	/// Ends the access unit's picture, if one is left.
	fn finish(&mut self, unit: &mut Progress) {
		if let Some(current) = unit.current.take() {
			match self.store(current) {
				Ok(()) => {
					if std::mem::take(&mut unit.irap) {
						self.refused = None;
					}
				}
				Err(error) => unit.lost = Some(error),
			}
		}
		// Nothing after an IRAP picture may refer to what came before it, even if it is lost.
		if std::mem::take(&mut unit.irap) {
			self.refused = unit.failed.filter(|error| matches!(error, DecodeError::Unsupported(_)));
			self.out
				.extend(self.dpb.lose_irap().into_iter().map(|entry| entry.handle));
		}
	}

	/// Filters a picture that is complete, and gives it to the picture buffer (C.5.2.3).
	fn store(&mut self, current: Current) -> Result<(), DecodeError> {
		let Current {
			described, shown, tag, ..
		} = current;
		let buffers = self.buffers.as_deref_mut().ok_or(DecodeError::Incomplete)?;
		if !buffers.picture.is_complete() {
			return Err(DecodeError::Incomplete);
		}
		let shared = buffers.frames.back_mut().ok_or(DecodeError::Incomplete)?;
		let frame = Arc::get_mut(shared).ok_or(DecodeError::Incomplete)?;
		buffers.filter.apply(frame)?;
		frame.extend();
		let picture = DecodedPicture {
			frame: Arc::clone(shared),
			shown,
			tag,
		};
		let output = self.dpb.store_picture(described, picture)?;
		self.out.extend(output.into_iter().map(|entry| entry.handle));
		Ok(())
	}

	/// The next picture in output order, if one is ready, borrowed until the next call.
	pub fn next_picture(&mut self) -> Option<&DecodedPicture> {
		self.shown = self.out.pop_front();
		self.shown.as_ref()
	}

	/// Ends the stream, releasing every picture held for output to [`next_picture`](Self::next_picture). Another may follow, and
	/// has to start with an IRAP picture.
	pub fn flush(&mut self) {
		self.out.extend(self.dpb.drain().into_iter().map(|entry| entry.handle));
		self.tracker.reset();
		// The DPB is empty. Keep only a frame to show and one to decode into
		// across streams. Queued and borrowed pictures keep their own Arcs.
		if let Some(buffers) = &mut self.buffers {
			buffers.frames.truncate(2);
		}
	}
}

impl Default for Decoder {
	fn default() -> Self {
		Self::new()
	}
}
