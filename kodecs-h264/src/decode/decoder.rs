//! [`Decoder`]: NAL units in, pictures out in output order.

use std::collections::VecDeque;
use std::sync::Arc;

use super::mc::Kernels;
use super::picture::{Format, Picture};
use super::refs::{self, Current, Dpb, Frame, Ref};
use super::slice::{Progress, Weighting};
use super::state::{Mbs, SliceParams};
use super::transform::Scaling;
use super::unescape::Unescaper;
use super::{deblock, sei, slice};
use crate::syntax::{
	Error, Level, Limits, Marking, Mmco, Nalu, NaluHeader, NaluType, Parser, PicOrderCnt, Pps, Profile, SliceHeader,
	SliceType, Sps, Unit, unescape, unescape_prefix,
};

/// The fallback NAL unit budget for a configured level that Table A-1 lacks: level 6.2's
/// MaxCPB of 800,000 kbit at cpbBrNalFactor 1500 (Table A-1, A.3.1).
const MAX_NAL_BYTES: usize = 800_000 * 1500 / 8;

/// How many bytes of a slice NAL unit, its header byte included, hold its PPS id: three `ue(v)`
/// of at most 63 bits each, with room for emulation prevention.
const PPS_ID_BYTES: usize = 48;

/// What a [`Decoder`] assumes of a stream and accepts from it. Start from
/// [`default`](Self::default), which decodes every level, and set the fields that differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
	/// The most pictures that precede any picture in decoding order and follow it in output
	/// order, such as a container's or catalog's reorder depth, for a stream whose VUI gives no
	/// `max_num_reorder_frames`. A stream that states its own depth keeps it.
	///
	/// Without either, pictures wait for the decoded picture buffer to fill, unless picture order
	/// count type 2 rules reordering out. Even Baseline's P pictures may be sent out of output
	/// order, so set 0 where the encoder is known not to. With a hint below the true depth, a
	/// picture that comes too late to output in order is dropped with [`Error::Order`]; one above
	/// it only adds delay.
	///
	/// ```
	/// let mut config = kodecs_h264::decode::Config::default();
	/// config.reorder = Some(0);
	/// config.max_level = kodecs_h264::Level::L4_1;
	/// let decoder = kodecs_h264::Decoder::with_config(config);
	/// ```
	pub reorder: Option<u8>,
	/// The highest level to decode, which bounds the size and number of pictures the decoder
	/// holds. It also caps each NAL unit at the level's derived byte budget. An SPS above it fails
	/// with [`Error::MaxLevel`], and so does each slice using it, while an oversized NAL fails with
	/// [`Error::Budget`].
	/// Level 1b counts as between 1 and 1.1, and a `level_idc`
	/// Table A-1 lacks as 6.2.
	pub max_level: Level,
}

impl Default for Config {
	/// No reorder hint, and every level.
	fn default() -> Self {
		Self {
			reorder: None,
			max_level: Level::L6_2,
		}
	}
}

/// An H.264 decoder for progressive 8-bit 4:2:0 streams up to High profile. It takes I, P,
/// and B slices with CAVLC or CABAC, weighted prediction, and scaling matrices.
///
/// Feed it raw NAL units in decoding order, one at a time, without start codes.
/// Use [`split_annex_b`](crate::split_annex_b)
/// when reading an Annex B stream. A `00 00 01` prefix is parsed as an unspecified NAL and
/// discarded. Each unit goes through the [`Decoding`] handle [`unit`](Self::unit) returns: whole
/// with [`finish_with`](Decoding::finish_with), or in pieces as they arrive with
/// [`push`](Decoding::push) and then [`finish`](Decoding::finish). After each call take the
/// pictures ready for output with [`next_picture`](Self::next_picture), on the handle while the
/// unit is open, until it returns `None`; [`flush`](Self::flush) releases the rest at the end of
/// the stream.
///
/// ```
/// use kodecs_h264::{Decoder, split_annex_b};
///
/// let bytes = std::fs::read("tests/data/bframes_64x64_pattern_30f.h264").unwrap();
/// let mut stream = bytes.as_slice();
/// let mut decoder = Decoder::new();
/// let mut pictures = 0;
/// while let Some(nal) = split_annex_b(&mut stream, bytes.len())? {
///     decoder.unit(0).finish_with(nal)?;
///     while let Some(picture) = decoder.next_picture() {
///         assert_eq!(picture.width(), 64);
///         pictures += 1;
///     }
/// }
/// // Reordered pictures can still be waiting, even on an incomplete last picture.
/// let result = decoder.flush();
/// while let Some(picture) = decoder.next_picture() {
///     assert_eq!(picture.width(), 64);
///     pictures += 1;
/// }
/// result?;
/// assert_eq!(pictures, 30);
/// # Ok::<(), kodecs_h264::Error>(())
/// ```
///
/// A slice decodes as its bytes arrive: each call decodes every macroblock the bytes so far
/// complete, and a picture is ready the moment its last macroblock is, before the unit ends. A
/// picture goes out as soon as the stream allows: at once when it says no reordering is needed
/// (`max_num_reorder_frames` of 0, or picture order count type 2). [`Config::reorder`] tells the
/// decoder what a stream leaves out. Set it to `Some(0)` only for known output-order streams
/// to avoid waiting for a full buffer when the VUI omits the depth. The pictures and errors
/// are the same however a unit is split.
///
/// A stream outside that scope, such as interlaced video, fails with
/// [`Error::Unsupported`], and a damaged one with another [`Error`]: nothing is concealed, except
/// that a picture goes out at its last macroblock, before the bytes after it are checked, so
/// damage there is reported after the picture, by the unit's later `push` or `finish`.
///
/// Once a reference picture is lost, whether missing or damaged, every P and B picture fails with
/// [`Error::Reference`] until the next IDR picture or recovery point; I pictures still decode. A
/// recovery point is an I picture after a recovery point SEI message whose `recovery_frame_cnt`
/// is 0, and a stream may be joined at one. Pictures decoded after it but output before it may
/// refer across it, so after a loss or a join those fail unless intra. Under picture order count
/// type 1, only a stream whose count cycle divides `MaxFrameNum` can start at one.
///
/// A missing picture shows as a gap in `frame_num`. When the SPS allows gaps, one can't be told
/// from a picture left out on purpose, so only a slice that predicts from the missing picture
/// fails, and a B slice under picture order count type 0 may predict from another in its place.
/// Losing a multiple of `MaxFrameNum` reference pictures leaves no gap at all, so after skipping
/// part of a stream, start a new decoder.
pub struct Decoder {
	config: Config,
	parser: Parser,
	kernels: Kernels,
	dpb: Dpb,
	/// The picture being decoded, until its last macroblock.
	building: Option<Building>,
	/// The SPS of the pictures decoded since the last IDR picture, and whether it passed the
	/// scope check.
	active: Option<Arc<Sps>>,
	/// Pictures ready for output, in order.
	out: VecDeque<Arc<Picture>>,
	/// The picture [`next_picture`](Self::next_picture) last returned.
	shown: Option<Arc<Picture>>,
	/// Picture buffers to reuse.
	free: Vec<Picture>,
	mbs: Mbs,
	order: Order,
	/// Whether a reference picture was lost, so every P and B picture is refused until an IDR
	/// picture or a recovery point.
	lost: bool,
	/// Whether an SEI message makes the next picture a recovery point.
	recovery: bool,
	/// The `PicOrderCnt` of the recovery point decoding started at, until the buffer holds
	/// every reference the encoder's may.
	joined: Option<i32>,
	/// The id of the last picture or inferred frame.
	id: u64,
	/// The NAL unit being received.
	incoming: Incoming,
}

/// A NAL unit being fed to a [`Decoder`], from [`Decoder::unit`]: its bytes go in with
/// [`push`](Self::push) as they arrive, and [`finish`](Self::finish) ends it. Dropping the handle
/// ends the unit too, discarding the error `finish` would return.
///
/// A unit fails at most once: after an error, its remaining bytes are ignored.
#[must_use = "a unit ends when dropped; `finish` returns its error"]
pub struct Decoding<'a> {
	decoder: &'a mut Decoder,
	tag: u64,
}

impl Decoding<'_> {
	/// Takes the unit's next bytes and decodes every macroblock they complete. Each call retries
	/// at most one macroblock the bytes before it left incomplete, so feed it pieces as they
	/// arrive, not a byte at a time.
	pub fn push(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.decoder.receive(bytes, self.tag, false)
	}

	/// Ends the unit, decoding the rest of it and checking its end.
	pub fn finish(self) -> Result<(), Error> {
		self.finish_with(&[])
	}

	/// Ends the unit with its last `bytes`: the whole unit, when it arrives at once.
	pub fn finish_with(self, bytes: &[u8]) -> Result<(), Error> {
		// Dropping `self` afterwards finds the unit ended.
		self.decoder.end_with(bytes, self.tag)
	}

	/// The next picture in output order, if one is ready, borrowed until the next call: a picture
	/// is ready at its last macroblock, before its unit ends.
	pub fn next_picture(&mut self) -> Option<&Picture> {
		self.decoder.next_picture()
	}
}

impl Drop for Decoding<'_> {
	fn drop(&mut self) {
		// Nothing is left to take the error; `finish` returns it.
		let _ = self.decoder.end();
	}
}

/// The NAL unit a [`Decoding`] is receiving.
#[derive(Default)]
enum Incoming {
	/// None: the next byte starts one.
	#[default]
	Idle,
	/// A unit that decodes once whole: a parameter set, SEI message, or the like, its bytes so
	/// far.
	Whole(Vec<u8>),
	/// A slice, decoding as it arrives.
	Slice(Box<Receiving>),
	/// The rest of a unit that failed, or that the decoder skips.
	Discard,
}

/// A slice NAL unit being received.
struct Receiving {
	nal: NaluHeader,
	/// The unit's tag.
	tag: u64,
	/// The unit's first bytes, held until they name its PPS, whose SPS's level bounds the
	/// unit's size, so the bytes decoded are the same however the unit is split.
	head: Vec<u8>,
	/// The most bytes the unit may hold, once known.
	limit: Option<usize>,
	/// The bytes taken past `head`, the header byte included.
	taken: usize,
	unescaper: Unescaper,
	/// The RBSP so far.
	rbsp: Vec<u8>,
	/// The slice, once its header has arrived.
	data: Option<Data>,
	/// The RBSP bytes already searched for a set bit the header may end at.
	scanned: usize,
	/// Whether the decoder skips the slice, checking only its bytes.
	skip: bool,
}

/// A slice whose header has arrived.
struct Data {
	header: SliceHeader,
	pps: Arc<Pps>,
	refs: [Vec<Option<Ref>>; 2],
	/// The slice's index into its picture's deblocking parameters.
	index: u32,
	cursor: slice::Cursor,
	/// Whether the last macroblock is decoded, leaving only the trailing bits to check.
	done: bool,
	/// Whether the slice started a picture over one still missing macroblocks, which its end
	/// reports.
	lost: bool,
}

/// The state picture order counts and `frame_num` gaps carry from one picture to the next
/// (8.2.1, 7.4.3).
#[derive(Debug, Default, Clone, Copy)]
struct Order {
	/// `prevPicOrderCntMsb` and `prevPicOrderCntLsb`, for type 0.
	prev_msb: i64,
	prev_lsb: i64,
	/// `prevFrameNumOffset` and `prevFrameNum`, for types 1 and 2.
	prev_offset: i64,
	prev_frame_num: u32,
	/// `PrevRefFrameNum`.
	prev_ref_frame_num: u32,
}

impl Order {
	/// FrameNumOffset of a non-IDR frame, coded or inferred (8-6, 8-11).
	fn frame_num_offset(&self, max_frame_num: u32, frame_num: u32) -> i64 {
		if frame_num < self.prev_frame_num {
			self.prev_offset + i64::from(max_frame_num)
		} else {
			self.prev_offset
		}
	}
}

/// `TopFieldOrderCnt` and `BottomFieldOrderCnt` of a frame under picture order count type 1
/// (8.2.1.2) or 2 (8.2.1.3), given its `FrameNumOffset`, whether it is a reference, whether it is
/// IDR, and its `delta_pic_order_cnt`; `None` under type 0.
fn frame_order(
	order: &PicOrderCnt,
	offset: i64,
	frame_num: u32,
	reference: bool,
	idr: bool,
	delta: [i32; 2],
) -> Option<(i64, i64)> {
	let frame_num = i64::from(frame_num);
	match order {
		PicOrderCnt::Lsb { .. } => None,
		PicOrderCnt::Cycle {
			offset_for_non_ref_pic,
			offset_for_top_to_bottom_field,
			offset_for_ref_frame,
			..
		} => {
			let cycle = offset_for_ref_frame.len() as i64;
			let mut abs = if cycle != 0 { offset + frame_num } else { 0 };
			if !reference && abs > 0 {
				abs -= 1;
			}
			let mut expected = 0i64;
			if abs > 0 {
				let delta: i64 = offset_for_ref_frame.iter().map(|&o| i64::from(o)).sum();
				let (count, in_cycle) = ((abs - 1) / cycle, (abs - 1) % cycle);
				expected = count * delta;
				for &o in &offset_for_ref_frame[..=in_cycle as usize] {
					expected += i64::from(o);
				}
			}
			if !reference {
				expected += i64::from(*offset_for_non_ref_pic);
			}
			let top = expected + i64::from(delta[0]);
			let bottom = top + i64::from(*offset_for_top_to_bottom_field) + i64::from(delta[1]);
			Some((top, bottom))
		}
		PicOrderCnt::Decode => {
			let temp = if idr {
				0
			} else if !reference {
				2 * (offset + frame_num) - 1
			} else {
				2 * (offset + frame_num)
			};
			Some((temp, temp))
		}
	}
}

/// `PicOrderCnt` of the frame numbered `frame_num` that a `frame_num` gap implies (8.2.5.2),
/// after the picture `order` describes: 0 under type 0, which gives it none.
fn inferred_order(
	pic_order_cnt: &PicOrderCnt,
	order: &Order,
	max_frame_num: u32,
	frame_num: u32,
) -> Result<i32, Error> {
	let offset = order.frame_num_offset(max_frame_num, frame_num);
	match frame_order(pic_order_cnt, offset, frame_num, true, false, [0, 0]) {
		// Both fields' counts are 32-bit (8.2.1), as for a coded frame.
		Some((top, bottom)) => match (i32::try_from(top), i32::try_from(bottom)) {
			(Ok(top), Ok(bottom)) => Ok(top.min(bottom)),
			_ => Err(Error::Range),
		},
		None => Ok(0),
	}
}

/// Checks the field order counts of every frame the gap before `frame_num` implies, including
/// those the sliding window evicts or [`Dpb::fill_gap`] skips, without visiting each of up to
/// `MaxFrameNum` frames.
///
/// The gap's `absFrameNum`s are consecutive. Under type 2 a count grows with it; under type 1,
/// at each place in the cycle a count is linear in the cycle number. Either way the counts'
/// extremes lie among the gap's first and last cycle length of frames, so only those are checked.
fn check_gap(pic_order_cnt: &PicOrderCnt, order: &Order, max_frame_num: u32, frame_num: u32) -> Result<(), Error> {
	let period = match pic_order_cnt {
		PicOrderCnt::Lsb { .. } => return Ok(()),
		// One more for an absFrameNum of 0, which falls outside the cycle.
		PicOrderCnt::Cycle {
			offset_for_ref_frame, ..
		} => offset_for_ref_frame.len() as u32 + 1,
		PicOrderCnt::Decode => 1,
	};
	let first = (order.prev_ref_frame_num + 1) % max_frame_num;
	let steps = (frame_num + max_frame_num - first) % max_frame_num;
	let head = period.min(steps);
	let tail = steps.saturating_sub(period).max(head);
	for k in (0..head).chain(tail..steps) {
		inferred_order(pic_order_cnt, order, max_frame_num, (first + k) % max_frame_num)?;
	}
	Ok(())
}

impl Receiving {
	/// Takes `bytes` of the unit into its RBSP, up to `limit` bytes in all.
	fn take(&mut self, bytes: &[u8], limit: usize) -> Result<(), Error> {
		let room = limit.saturating_sub(self.taken);
		let now = &bytes[..bytes.len().min(room)];
		// The header byte is no part of the RBSP.
		let payload = if self.taken == 0 {
			now.get(1..).unwrap_or(&[])
		} else {
			now
		};
		self.taken += now.len();
		self.unescaper.push(payload, &mut self.rbsp)?;
		if now.len() < bytes.len() {
			return Err(Error::Budget);
		}
		Ok(())
	}
}

/// Whether a NAL unit whose first byte is `first` belongs to the SVC, MVC, or 3D-AVC extensions.
fn extension(first: u8) -> bool {
	matches!(
		NaluType::new(first & 0x1f),
		NaluType::PrefixUnit | NaluType::SubsetSps | NaluType::DepthSps | NaluType::SliceExt | NaluType::SliceDepth
	)
}

/// The picture being decoded.
struct Building {
	pic: Picture,
	sps: Arc<Sps>,
	/// The first slice's header, which every later slice must agree with.
	header: SliceHeader,
	nal: NaluHeader,
	id: u64,
	poc: i64,
	/// `PicOrderCntMsb` (type 0) or `FrameNumOffset` (types 1 and 2), for the next picture.
	msb_or_offset: i64,
	/// The next macroblock in decoding order.
	next_mb: usize,
	/// The macroblock rows already deblocked.
	deblocked: usize,
	slices: Vec<SliceParams>,
	role: Role,
}

/// What a picture may predict from, and what may predict from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
	/// Whatever the stream says.
	Whole,
	/// Nothing, either way: an I picture after a lost reference picture, decoded for output alone.
	Alone,
	/// Nothing: a picture output before the recovery point decoding started at, so it may refer
	/// across it. Refused unless intra, it still takes its place among the references.
	Leading,
}

impl Default for Decoder {
	fn default() -> Self {
		Self::new()
	}
}

impl Decoder {
	/// A decoder that has seen no parameter sets, using the fastest kernels this CPU runs.
	pub fn new() -> Self {
		Self::with_kernels(Kernels::detect())
	}

	/// A decoder as [`new`](Self::new) makes, but following `config`.
	pub fn with_config(config: Config) -> Self {
		Self::with_config_and_kernels(config, Kernels::detect())
	}

	/// A decoder that has seen no parameter sets, running `kernels`.
	pub(crate) fn with_kernels(kernels: Kernels) -> Self {
		Self::with_config_and_kernels(Config::default(), kernels)
	}

	fn with_config_and_kernels(config: Config, kernels: Kernels) -> Self {
		Self {
			parser: Parser::new(max_nal_bytes_for_level(config.max_level)),
			config,
			kernels,
			dpb: Dpb::new(),
			building: None,
			active: None,
			out: VecDeque::new(),
			shown: None,
			free: Vec::new(),
			mbs: Mbs::default(),
			order: Order::default(),
			lost: false,
			recovery: false,
			joined: None,
			id: 0,
			incoming: Incoming::Idle,
		}
	}

	/// Starts a NAL unit whose pictures carry `tag` out through [`Picture::tag`]. Feed its bytes,
	/// without its start code, through the handle, which ends the unit when finished or dropped.
	pub fn unit(&mut self, tag: u64) -> Decoding<'_> {
		// A handle leaked with `mem::forget` left its unit open; end it rather than join the next
		// unit's bytes to it. That unit's error has no caller left to take it.
		let _ = self.end();
		Decoding { decoder: self, tag }
	}

	/// Ends the stream, releasing every picture held for output. A picture missing macroblocks
	/// is dropped. Valid pictures queued in the decoded picture buffer remain available through
	/// [`next_picture`](Self::next_picture), even when this returns [`Error::Incomplete`].
	pub fn flush(&mut self) -> Result<(), Error> {
		// As in `unit`, for a leaked handle.
		let _ = self.end();
		let incomplete = self.building.is_some();
		self.abandon();
		let mut out = Vec::new();
		self.dpb.flush(&mut out);
		self.out.extend(out);
		self.dpb.clear();
		self.active = None;
		self.order = Order::default();
		self.joined = None;
		self.lost = false;
		self.recovery = false;
		if incomplete {
			return Err(Error::Incomplete);
		}
		Ok(())
	}

	/// The next picture in output order, if one is ready, borrowed until the next call.
	pub fn next_picture(&mut self) -> Option<&Picture> {
		let next = self.out.pop_front()?;
		if let Some(shown) = self.shown.replace(next) {
			self.recycle(shown);
		}
		self.shown.as_deref()
	}

	/// Keeps a picture's buffer for reuse if nothing else holds it. Also reusing those still held here,
	/// as references, saved no decode time: https://github.com/moq-dev/kodecs/pull/524.
	fn recycle(&mut self, pic: Arc<Picture>) {
		if let Ok(pic) = Arc::try_unwrap(pic) {
			// Two spare buffers cover the picture being decoded and the one shown.
			if self.free.len() < 2 {
				self.free.push(pic);
			}
		}
	}

	/// Ends the open NAL unit with its last `bytes`, decoding the rest of it and checking its end.
	fn end_with(&mut self, bytes: &[u8], tag: u64) -> Result<(), Error> {
		if bytes.is_empty() && matches!(self.incoming, Incoming::Idle) {
			// A unit holds at least its header byte.
			return self.whole(bytes);
		}
		let result = self.receive(bytes, tag, true);
		self.incoming = Incoming::Idle;
		result
	}

	/// Ends the open unit, if any.
	fn end(&mut self) -> Result<(), Error> {
		if matches!(self.incoming, Incoming::Idle) {
			return Ok(());
		}
		self.end_with(&[], 0)
	}

	/// Takes the next bytes of the unit being received, `complete` once no more follow.
	fn receive(&mut self, bytes: &[u8], tag: u64, complete: bool) -> Result<(), Error> {
		let incoming = match std::mem::take(&mut self.incoming) {
			Incoming::Idle => match bytes.first() {
				None => return Ok(()),
				// Slices decode as they arrive; a malformed header byte fails once whole.
				Some(&first)
					if first & 0x80 == 0 && matches!(NaluType::new(first), NaluType::Slice | NaluType::SliceIdr) =>
				{
					Incoming::Slice(Box::new(Receiving {
						nal: NaluHeader {
							ref_idc: (first >> 5) & 3,
							type_: NaluType::new(first),
						},
						tag,
						head: Vec::new(),
						limit: None,
						taken: 0,
						unescaper: Unescaper::default(),
						rbsp: Vec::new(),
						data: None,
						scanned: 0,
						skip: false,
					}))
				}
				Some(_) => Incoming::Whole(Vec::new()),
			},
			incoming => incoming,
		};
		let (result, incoming) = match incoming {
			Incoming::Idle | Incoming::Discard => (Ok(()), Incoming::Discard),
			Incoming::Whole(mut raw) => {
				let first = raw.first().or(bytes.first()).copied().unwrap_or(0);
				let limit = if extension(first) {
					self.config_max_nal_bytes()
				} else {
					self.parser.max_nal_bytes()
				};
				if raw.len() + bytes.len() > limit {
					(Err(Error::Budget), Incoming::Discard)
				} else if complete && raw.is_empty() {
					(self.whole(bytes), Incoming::Discard)
				} else if complete {
					raw.extend_from_slice(bytes);
					(self.whole(&raw), Incoming::Discard)
				} else {
					raw.extend_from_slice(bytes);
					(Ok(()), Incoming::Whole(raw))
				}
			}
			Incoming::Slice(mut slice) => match self.receive_slice(&mut slice, bytes, complete) {
				Ok(()) => (Ok(()), Incoming::Slice(slice)),
				Err(err) => (Err(err), Incoming::Discard),
			},
		};
		self.incoming = incoming;
		result
	}

	/// Decodes a unit that decodes only whole: anything but a slice of a picture.
	fn whole(&mut self, nal: &[u8]) -> Result<(), Error> {
		// The SVC, MVC, and 3D-AVC units an Annex A decoder ignores to decode the base layer
		// (7.4.1.2.2). Their layers' levels live in subset SPSes the parser doesn't read, so the
		// decoder's own bound checks them instead of the base layer's level.
		if nal.first().is_some_and(|&first| extension(first)) {
			let budget = self.config_max_nal_bytes();
			unescape(Nalu::new(nal, budget)?.payload, budget)?;
			return Ok(());
		}
		if nal.first().is_some_and(|&first| NaluType::new(first) == NaluType::Sei) {
			let budget = self.parser.max_nal_bytes();
			let rbsp = unescape(Nalu::new(nal, budget)?.payload, budget)?;
			self.recovery |= sei::recovers(&rbsp);
			return Ok(());
		}
		match self.parser.parse(nal)? {
			// The parser keeps an SPS refused here, as its NAL budget follows the stream, so each
			// slice is checked too.
			Unit::Sps(sps) => check_level(&sps, self.config.max_level),
			// Only data partition A comes here.
			Unit::Slice { .. } => Err(Error::Unsupported),
			// The message's own picture never came.
			Unit::Other(NaluType::AuDelimiter) => {
				self.recovery = false;
				Ok(())
			}
			_ => Ok(()),
		}
	}

	fn config_max_nal_bytes(&self) -> usize {
		max_nal_bytes_for_level(self.config.max_level)
	}

	/// Takes the next bytes of a slice.
	fn receive_slice(&mut self, slice: &mut Receiving, mut bytes: &[u8], complete: bool) -> Result<(), Error> {
		// Bytes past damage or the size limit are refused only after those before them decode,
		// so the error is the same however the unit is split.
		let mut status = Ok(());
		if slice.limit.is_none() {
			let take = bytes.len().min(PPS_ID_BYTES - slice.head.len());
			slice.head.extend_from_slice(&bytes[..take]);
			bytes = &bytes[take..];
			let limit = match self.slice_limit(&slice.head) {
				Some(limit) => limit,
				None if slice.head.len() < PPS_ID_BYTES && !complete => return Ok(()),
				None => self.parser.max_nal_bytes(),
			};
			slice.limit = Some(limit);
			let head = std::mem::take(&mut slice.head);
			status = slice.take(&head, limit);
		}
		if status.is_ok() {
			status = slice.take(bytes, slice.limit.unwrap_or(0));
		}
		if slice.skip {
			// A skipped slice's bytes are still checked, as when it arrives whole.
			slice.rbsp.clear();
			return status;
		}
		let decoded = self.decode_slice(slice, complete && status.is_ok());
		match (decoded, status) {
			(Err(err), _) => Err(err),
			(_, Err(err)) => {
				// As for a macroblock that fails, the picture this slice was decoding is lost
				// with it, not reported again as incomplete by the next.
				if slice.data.is_some() {
					self.damaged(slice.nal);
				} else {
					self.lost |= slice.nal.ref_idc != 0;
				}
				Err(err)
			}
			(Ok(()), Ok(())) => Ok(()),
		}
	}

	/// The most bytes a slice whose unit starts with `head` may hold, once `head` names its PPS:
	/// its SPS's level's bound (A.3.1), or the parser's when it has neither.
	fn slice_limit(&self, head: &[u8]) -> Option<usize> {
		let (rbsp, _) = unescape_prefix(head.get(1..)?);
		let id = SliceHeader::pps_id(&rbsp).ok()?;
		let max = self.parser.max_nal_bytes();
		let sps = self.parser.pps(id).and_then(|pps| self.parser.sps(pps.sps_id));
		Some(sps.map_or(max, |sps| max.min(sps.limits.max_nal_bytes)))
	}

	/// Decodes what the slice's RBSP so far allows: its header once whole, then its macroblocks.
	fn decode_slice(&mut self, slice: &mut Receiving, complete: bool) -> Result<(), Error> {
		if slice.data.is_none() && !slice.skip {
			// The header so far ends at the RBSP's last set bit, so until a later one arrives it
			// fails the same; checking only the new bytes keeps a long run of zeros linear.
			let fresh = slice.rbsp[slice.scanned..].iter().any(|&b| b != 0);
			slice.scanned = slice.rbsp.len();
			if !complete && !fresh {
				return Ok(());
			}
			let parsed = (|| {
				let pps = self
					.parser
					.pps(SliceHeader::pps_id(&slice.rbsp)?)
					.ok_or(Error::Missing)?;
				let sps = self.parser.sps(pps.sps_id).ok_or(Error::Missing)?;
				let header = SliceHeader::parse(&slice.rbsp, slice.nal, sps, pps)?;
				Ok((header, Arc::clone(sps), Arc::clone(pps)))
			})();
			let (header, sps, pps) = match parsed {
				// The header runs past the bytes so far.
				Err(Error::Eof | Error::NoStopBit) if !complete => return Ok(()),
				// A header that fails leaves the picture being decoded alone, but its own is lost.
				Err(err) => {
					self.recovery = false;
					self.lost |= slice.nal.ref_idc != 0;
					return Err(err);
				}
				Ok(parsed) => parsed,
			};
			// A decoder may discard redundant pictures when the primary one decodes (7.4.3).
			if header.redundant_pic_cnt > 0 {
				slice.skip = true;
				slice.rbsp.clear();
				return Ok(());
			}
			// A slice of another picture while one still misses macroblocks loses that one, but
			// starts its own, so a lost slice costs no more than its picture.
			// A first slice starts a picture even when it repeats the lost one's identity, as an
			// IDR after a burst of loss can.
			let lost = self.building.as_ref().is_some_and(|b| {
				!same_picture(b, slice.nal, &header, &sps) || (header.first_mb_in_slice == 0 && b.next_mb != 0)
			});
			if lost {
				self.abandon();
			}
			// A slice of the last picture, which failed before it, loses nothing more.
			let counted = header.idr_pic_id.is_none() && header.frame_num == self.order.prev_ref_frame_num;
			match self.open(slice.nal, header, &sps, pps, slice.tag) {
				Ok(mut data) => {
					data.lost = lost;
					slice.data = Some(data);
				}
				Err(err) => {
					if self.building.is_some() || !counted {
						self.damaged(slice.nal);
					}
					return Err(err);
				}
			}
		}
		let Some(data) = slice.data.as_mut() else {
			return Ok(());
		};
		if let Err(err) = self.decode_data(data, &slice.rbsp, complete) {
			// A picture out of order is intact, so what follows may still predict from it.
			if err != Error::Order {
				self.damaged(slice.nal);
			}
			return Err(err);
		}
		if data.lost && complete {
			return Err(Error::Incomplete);
		}
		Ok(())
	}

	/// Drops the picture being decoded, if any, as missing or damaged.
	fn abandon(&mut self) {
		if let Some(b) = self.building.take()
			&& b.nal.ref_idc != 0
		{
			// Nothing after the recovery point needs a leading picture, only its place among the
			// references, unless it dropped the rest of them (memory_management_control_operation 5).
			self.lost |= b.role != Role::Leading || self.store(b, false).is_err() || self.joined.is_none();
		}
	}

	/// Drops the picture a slice of `nal` failed in: the one being decoded, or, once that is
	/// finished or before it starts, one only the slice tells of.
	fn damaged(&mut self, nal: NaluHeader) {
		if self.building.is_some() {
			self.abandon();
		} else {
			self.lost |= nal.ref_idc != 0;
		}
	}

	/// Opens a slice of the current picture, or starts the next picture with it.
	fn open(
		&mut self,
		header_nal: NaluHeader,
		header: SliceHeader,
		sps: &Arc<Sps>,
		pps: Arc<Pps>,
		tag: u64,
	) -> Result<Data, Error> {
		let recovery = std::mem::take(&mut self.recovery);
		check_level(sps, self.config.max_level)?;
		check_scope(sps, &header)?;
		match &self.building {
			None => {
				if header.first_mb_in_slice != 0 {
					return Err(Error::Incomplete);
				}
				self.start(header_nal, &header, sps, tag, recovery)?;
			}
			Some(b) => {
				// Slices arrive in order, with none missing.
				if !same_picture(b, header_nal, &header, sps) || header.first_mb_in_slice as usize != b.next_mb {
					return Err(Error::Incomplete);
				}
			}
		}

		let Some(building) = self.building.as_mut() else {
			return Err(Error::Incomplete);
		};
		if building.role != Role::Whole && header.slice_type != SliceType::I {
			return Err(Error::Reference);
		}
		let cur = Current::new(&building.sps, header.frame_num)?;
		let active = [
			usize::from(header.num_ref_idx_l0_active),
			usize::from(header.num_ref_idx_l1_active),
		];
		let (list0, list1) = match header.slice_type {
			SliceType::P => (
				self.dpb.list0(&cur, active[0], header.modification_l0.as_deref())?,
				Vec::new(),
			),
			SliceType::B => self.dpb.lists_b(
				&cur,
				building.poc as i32,
				matches!(building.sps.pic_order_cnt, PicOrderCnt::Lsb { .. }),
				active[0],
				active[1],
				header.modification_l0.as_deref(),
				header.modification_l1.as_deref(),
			)?,
			_ => (Vec::new(), Vec::new()),
		};
		let resolve = |list: Vec<Option<usize>>| {
			list.into_iter()
				.map(|i| i.and_then(|i| self.dpb.get(i)))
				.collect::<Vec<Option<Ref>>>()
		};
		let mut refs = [resolve(list0), resolve(list1)];
		if let Some(point) = self.joined {
			let explicit = [&header.modification_l0, &header.modification_l1].map(|m| m.as_ref().map_or(0, Vec::len));
			let bidirectional = header.slice_type == SliceType::B;
			let poc = building.poc as i32;
			let ahead = refs[1].iter().flatten().any(|r| !r.long_term && r.poc > poc);
			for (list, refs) in refs.iter_mut().enumerate() {
				for (i, entry) in refs.iter_mut().enumerate() {
					// Frames the buffer lacks come after those before the current picture in
					// output order, in either list, so what follows them has an unknown index,
					// unless a command put it there. List 1 also swaps its first two entries
					// when none follow the current picture, by a count that may lack one.
					let unknown = |r: &Ref| {
						let shifted = match list {
							0 => r.poc > poc,
							_ => !ahead && self.dpb.single(),
						};
						r.poc < point || i >= explicit[list] && (r.long_term || bidirectional && shifted)
					};
					if entry.as_ref().is_some_and(unknown) {
						*entry = None;
					}
				}
			}
		}

		let index = building.slices.len() as u32;
		building.slices.push(SliceParams {
			disable: header.disable_deblocking_filter_idc,
			alpha_offset: header.slice_alpha_c0_offset_div2 << 1,
			beta_offset: header.slice_beta_offset_div2 << 1,
			chroma_qp_offset: [pps.chroma_qp_index_offset, pps.second_chroma_qp_index_offset],
		});
		let cursor = slice::Cursor::new(
			header.first_mb_in_slice as usize,
			header.slice_qp,
			header.header_bit_size - 8,
			header.slice_type,
			pps.entropy_coding_mode.then_some(header.cabac_init_idc),
		);
		Ok(Data {
			header,
			pps,
			refs,
			index,
			cursor,
			done: false,
			lost: false,
		})
	}

	/// Decodes the macroblocks the RBSP so far completes, deblocking each row once the row
	/// below it is reconstructed and finishing the picture at its last macroblock. Once the
	/// RBSP is `complete`, checks its trailing bits.
	fn decode_data(&mut self, data: &mut Data, rbsp: &[u8], complete: bool) -> Result<(), Error> {
		if !data.done {
			let Some(building) = self.building.as_mut() else {
				return Err(Error::Incomplete);
			};
			let (header, pps) = (&data.header, &data.pps);
			let width = building.sps.width_mbs as usize;
			let height = building.sps.height_mbs as usize;
			let weighting = match (header.slice_type, &header.weights) {
				(_, Some(table)) => Weighting::Explicit(table),
				(SliceType::B, None) if pps.weighted_bipred_idc == 2 => Weighting::Implicit,
				_ => Weighting::Default,
			};
			let mut decoder = slice::Slice {
				kernels: &self.kernels,
				pic: &mut building.pic,
				mbs: &mut self.mbs,
				refs: [&data.refs[0], &data.refs[1]],
				kind: header.slice_type,
				index: data.index,
				first: header.first_mb_in_slice as usize,
				height,
				qp: header.slice_qp,
				constrained: pps.constrained_intra_pred,
				chroma_qp_offset: [pps.chroma_qp_index_offset, pps.second_chroma_qp_index_offset],
				transform_8x8: pps.transform_8x8_mode,
				extended_levels: building.sps.profile == Profile::High,
				scaling: Scaling(pps.scaling.as_ref().or(building.sps.scaling.as_ref())),
				poc: building.poc as i32,
				direct_spatial: header.direct_spatial_mv_pred,
				direct_8x8: building.sps.direct_8x8_inference,
				mv_range: slice::mv_range(building.sps.level),
				weighting,
				last_qp_delta: 0,
				mvd_ctx: [[[0; 2]; 16]; 2],
				ref_ctx: [0; 2],
			};
			let progress = decoder.decode(rbsp, complete, &mut data.cursor)?;
			data.done = progress == Progress::Done;
			let next = data.cursor.addr;
			building.next_mb = next;

			// Each row is deblocked once the row below it, which predicts from its unfiltered
			// samples, is reconstructed.
			let rows = next / width;
			while building.deblocked + 1 < rows {
				deblock::row(
					&mut building.pic.planes,
					&building.pic.motion,
					&self.mbs,
					&building.slices,
					building.deblocked,
				);
				building.deblocked += 1;
			}
			if data.done && next == width * height {
				self.finish()?;
			}
		}
		if complete {
			data.cursor.finish(rbsp)?;
		}
		Ok(())
	}

	/// Starts a picture with its first slice: the buffer's output and marking an IDR picture
	/// implies, any `frame_num` gap, and its picture order count.
	///
	/// After a loss, or with no sequence yet, an I picture that `recovery` makes a recovery point
	/// starts one as an IDR picture does.
	fn start(
		&mut self,
		nal: NaluHeader,
		header: &SliceHeader,
		sps: &Arc<Sps>,
		tag: u64,
		recovery: bool,
	) -> Result<(), Error> {
		let idr = header.idr_pic_id.is_some();
		let resized = self
			.active
			.as_ref()
			.is_none_or(|a| a.width_mbs != sps.width_mbs || a.height_mbs != sps.height_mbs);
		let cur = Current::new(sps, header.frame_num)?;
		let size = refs::size(sps)?;
		let max_frame_num = cur.max_frame_num();
		let intra = header.slice_type == SliceType::I;
		// A sequence starts with an IDR picture, and its SPS holds until the next (7.4.1.2.1).
		let other = self
			.active
			.as_ref()
			.is_none_or(|a| !Arc::ptr_eq(a, sps) && **a != **sps);
		let gap = header.frame_num != (self.order.prev_ref_frame_num + 1) % max_frame_num;
		// Without gaps allowed, one is a loss. No frame repeats its last reference's number
		// (7.4.3), so one that does follows a gap too, such as a lost IDR picture's.
		self.lost |= !idr && (other || gap && !sps.gaps_in_frame_num_allowed);
		let join = !idr && self.lost && recovery && intra && joinable(&sps.pic_order_cnt, max_frame_num);
		if self.lost && !idr && !join && (other || !intra) {
			return Err(Error::Reference);
		}
		let mut out = Vec::new();
		if idr || join {
			// Prior pictures go out, unless no_output_of_prior_pics_flag discards them, then
			// nothing stays for reference (C.4.4).
			if !matches!(header.marking, Some(Marking::Idr(true, _))) {
				self.dpb.flush(&mut out);
				self.out.extend(out.drain(..));
			}
			self.dpb.clear();
			self.active = Some(Arc::clone(sps));
			self.joined = None;
			self.order = if idr {
				Order::default()
			} else {
				// Only differences between picture order counts matter, so they may start from
				// any multiple of their period; one past 0 keeps absFrameNum positive.
				Order {
					prev_lsb: header.pic_order_cnt_lsb.into(),
					prev_offset: max_frame_num.into(),
					prev_frame_num: header.frame_num,
					prev_ref_frame_num: (header.frame_num + max_frame_num - 1) % max_frame_num,
					..Order::default()
				}
			};
		}
		if gap && !idr && !self.lost {
			// Under types 1 and 2 the inferred frames take picture order counts, which order them
			// in B slices' lists (8.2.5.2); type 0 leaves them none. Every one must be in range,
			// checked before the buffer changes.
			let order = self.order;
			check_gap(&sps.pic_order_cnt, &order, max_frame_num, header.frame_num)?;
			let since = self.id;
			let filled = self
				.dpb
				.fill_gap(self.order.prev_ref_frame_num, &cur, size, &mut self.id, &mut out);
			// Pictures the gap bumped out are output even when a later step fails.
			self.out.extend(out.drain(..));
			filled?;
			self.dpb.order_inferred(since, |frame_num| {
				inferred_order(&sps.pic_order_cnt, &order, max_frame_num, frame_num)
			})?;
			// The last inferred reference is also the previous picture for types 1 and 2
			// (8.2.5.2). A full gap can wrap back to the same coded frame_num.
			let last = (header.frame_num + max_frame_num - 1) % max_frame_num;
			self.order.prev_ref_frame_num = last;
			if !matches!(sps.pic_order_cnt, PicOrderCnt::Lsb { .. }) {
				self.order.prev_offset = order.frame_num_offset(max_frame_num, last);
				self.order.prev_frame_num = last;
			}
		}

		let (poc, msb_or_offset) = self.poc(nal, header, sps)?;
		if join {
			self.joined = Some(poc as i32);
			// A command before the recovery point may have allowed any long-term index the stream
			// has room for.
			let most = Mmco::MaxLong(sps.max_num_ref_frames.into());
			self.dpb.mark(&cur, None, Some(&[most]))?;
		}
		let role = if self.lost && !idr && !join {
			Role::Alone
		} else if self.joined.is_some_and(|point| poc < i64::from(point)) {
			Role::Leading
		} else {
			Role::Whole
		};
		let format = Format::new(sps)?;
		if resized {
			self.free.clear();
		}
		let mut pic = match self.free.pop().and_then(|pic| pic.reuse(&format, tag)) {
			Some(pic) => pic,
			None => Picture::new(&format, tag),
		};
		pic.motion.reset(format.width_mbs() * format.height_mbs());
		self.mbs.reset(format.width_mbs(), format.height_mbs());
		self.id += 1;
		self.building = Some(Building {
			pic,
			sps: Arc::clone(sps),
			header: header.clone(),
			nal,
			id: self.id,
			poc,
			msb_or_offset,
			next_mb: 0,
			deblocked: 0,
			slices: Vec::new(),
			role,
		});
		self.lost &= !(idr || join);
		Ok(())
	}

	/// `PicOrderCnt` of a frame (8.2.1), with the `PicOrderCntMsb` or `FrameNumOffset` the next
	/// picture derives its own from.
	fn poc(&self, nal: NaluHeader, header: &SliceHeader, sps: &Sps) -> Result<(i64, i64), Error> {
		let idr = header.idr_pic_id.is_some();
		let (top, bottom, carry) = match &sps.pic_order_cnt {
			PicOrderCnt::Lsb { log2_max_lsb } => {
				let max_lsb = 1i64 << log2_max_lsb;
				let lsb = i64::from(header.pic_order_cnt_lsb);
				let (prev_msb, prev_lsb) = (self.order.prev_msb, self.order.prev_lsb);
				let msb = if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
					prev_msb + max_lsb
				} else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
					prev_msb - max_lsb
				} else {
					prev_msb
				};
				let top = msb + lsb;
				(top, top + i64::from(header.delta_pic_order_cnt_bottom), msb)
			}
			_ => {
				let offset = if idr {
					0
				} else {
					self.order
						.frame_num_offset(1 << sps.log2_max_frame_num, header.frame_num)
				};
				let (top, bottom) = frame_order(
					&sps.pic_order_cnt,
					offset,
					header.frame_num,
					nal.ref_idc != 0,
					idr,
					header.delta_pic_order_cnt,
				)
				.ok_or(Error::Range)?;
				(top, bottom, offset)
			}
		};
		let poc = top.min(bottom);
		// Picture order counts are 32-bit (8.2.1).
		if i32::try_from(top).is_err() || i32::try_from(bottom).is_err() {
			return Err(Error::Range);
		}
		Ok((poc, carry))
	}

	/// Finishes the picture once its last macroblock is decoded: the rest of the deblocking, its
	/// padding, its marking, and its place in the buffer.
	fn finish(&mut self) -> Result<(), Error> {
		let Some(mut b) = self.building.take() else {
			return Ok(());
		};
		let height = b.sps.height_mbs as usize;
		while b.deblocked < height {
			deblock::row(&mut b.pic.planes, &b.pic.motion, &self.mbs, &b.slices, b.deblocked);
			b.deblocked += 1;
		}
		// Only a reference picture is ever predicted from, so only its padding is read.
		if b.nal.ref_idc != 0 {
			b.pic.extend();
		}
		self.store(b, true)
	}

	/// Marks a picture and gives it its place in the buffer, holding its samples only when it
	/// `decoded`; otherwise it is a reference no slice may predict from.
	fn store(&mut self, b: Building, decoded: bool) -> Result<(), Error> {
		let idr = b.header.idr_pic_id.is_some();
		let reference = b.nal.ref_idc != 0;
		let cur = Current::new(&b.sps, b.header.frame_num)?;
		let mut out = Vec::new();
		let mut long_term = None;
		let mut mmco5 = false;
		if reference {
			let (idr_long, ops): (Option<bool>, Option<&[Mmco]>) = match &b.header.marking {
				Some(Marking::Idr(_, long)) => (Some(*long), None),
				Some(Marking::Adaptive(ops)) => (None, Some(ops)),
				_ => (None, None),
			};
			mmco5 = ops.is_some_and(|ops| ops.contains(&Mmco::ForgetAll));
			if let (Some(_), Some(ops), true) = (self.joined, ops, b.role != Role::Alone) {
				long_term = self.dpb.mark_joined(&cur, ops)?;
			} else if b.role != Role::Alone {
				long_term = self.dpb.mark(&cur, idr.then_some(idr_long.unwrap_or(false)), ops)?;
			}
			if mmco5 {
				// As after an IDR picture, prior pictures go out before this one (C.4.4).
				self.dpb.flush(&mut out);
				self.joined = None;
			}
			if b.role != Role::Alone {
				self.dpb.check_references(&cur, true)?;
			}
		}

		// After memory_management_control_operation 5 the picture counts as frame_num 0 at
		// picture order count 0 (8.2.1).
		let (frame_num, poc) = if mmco5 { (0, 0) } else { (b.header.frame_num, b.poc) };
		let frame = Frame {
			pic: decoded.then(|| Arc::new(b.pic)),
			id: b.id,
			frame_num,
			long_term,
			reference: reference && b.role != Role::Alone,
			output: decoded,
			poc: poc as i32,
		};
		let stored = self.dpb.store(frame, refs::size(&b.sps)?, &mut out);
		// Frames go out once more wait than the stream reorders, not only when the buffer fills
		// (C.4.5.3): a stream that never reorders outputs each picture as it finishes. The
		// picture was stored first, so one out of order was already refused rather than bumped.
		if (stored.is_ok() || stored == Err(Error::Order))
			&& let Some(reorder) = reorder(&b.sps, self.config.reorder)
		{
			while self.dpb.waiting() > reorder {
				match self.dpb.bump() {
					Some(pic) => out.push(pic),
					None => break,
				}
			}
		}
		// The pictures out before an error still go out.
		self.out.extend(out);
		// A picture refused for its order still counts to what follows, so a stream that
		// continues past the error finds the numbering unbroken.
		if stored.is_err() && stored != Err(Error::Order) {
			return stored;
		}

		if self.dpb.full(&cur) {
			self.joined = None;
		}

		let order = &mut self.order;
		if matches!(b.sps.pic_order_cnt, PicOrderCnt::Lsb { .. }) {
			if reference {
				if mmco5 {
					// prevPicOrderCntLsb is the frame's TopFieldOrderCnt after the reset (8-3).
					let top = i64::from(b.header.pic_order_cnt_lsb) + b.msb_or_offset;
					order.prev_msb = 0;
					order.prev_lsb = top - b.poc;
				} else {
					order.prev_msb = b.msb_or_offset;
					order.prev_lsb = b.header.pic_order_cnt_lsb.into();
				}
			}
		} else {
			order.prev_offset = if mmco5 { 0 } else { b.msb_or_offset };
		}
		order.prev_frame_num = frame_num;
		if reference {
			order.prev_ref_frame_num = frame_num;
		}
		stored
	}
}

/// Whether picture order counts can start at any picture, up to a constant. Under type 1 they
/// follow absFrameNum's place in a cycle (8.2.1.2), which `frame_num` gives only when the cycle
/// divides `MaxFrameNum`.
fn joinable(order: &PicOrderCnt, max_frame_num: u32) -> bool {
	match order {
		PicOrderCnt::Cycle {
			offset_for_ref_frame, ..
		} => max_frame_num.is_multiple_of(offset_for_ref_frame.len().max(1) as u32),
		PicOrderCnt::Lsb { .. } | PicOrderCnt::Decode => true,
	}
}

/// The most frames that may wait for output with no more decoded: `max_num_reorder_frames`
/// when the VUI gives it (E.2.1), none under picture order count type 2, whose output order is
/// decoding order (8.2.1.3), and otherwise the caller's `hint`, without which output is left to
/// the buffer's fullness.
///
/// Baseline is no exception: it has no B slices, but conformance streams such as HCBP1_HHI_A and
/// MR4_TANDBERG_C send P pictures out of output order without stating a depth.
fn reorder(sps: &Sps, hint: Option<u8>) -> Option<usize> {
	if matches!(sps.pic_order_cnt, PicOrderCnt::Decode) {
		return Some(0);
	}
	let stated = sps.vui.as_ref().and_then(|vui| vui.restriction.as_ref());
	stated
		.map(|restriction| restriction.max_num_reorder_frames)
		.or(hint)
		.map(usize::from)
}

/// Fails a sequence whose level is above `max`.
fn check_level(sps: &Sps, max: Level) -> Result<(), Error> {
	if level_order(sps) > order_of(max) {
		return Err(Error::MaxLevel);
	}
	Ok(())
}

/// Where `level` falls among the levels, each `level_idc` doubled to leave level 1b, coded as 9,
/// its place between 1 and 1.1 (Table A-1).
fn order_of(level: Level) -> u16 {
	match level.value() {
		9 => 21,
		value => 2 * u16::from(value),
	}
}

/// The largest NAL unit budget for a configured level, using High's `cpbBrNalFactor` (A.3.1).
/// A configured level Table A-1 lacks has no limit of its own, so it falls back to level 6.2's.
fn max_nal_bytes_for_level(level: Level) -> usize {
	Limits::new(Profile::High, false, level).map_or(MAX_NAL_BYTES, |limits| limits.max_nal_bytes)
}

/// Where the level whose limits the parser held `sps` to falls: level 1b however it is coded, and
/// 6.2 for one Table A-1 lacks for the profile.
fn level_order(sps: &Sps) -> u16 {
	let constraint_set3 = sps.constraint_flags & 0x10 != 0;
	if Limits::new(sps.profile, constraint_set3, sps.level).is_err() {
		return order_of(Level::L6_2);
	}
	// constraint_set3_flag tells 1b from 1.1 outside the High profiles (A.3.1).
	match (sps.profile, sps.level) {
		(Profile::Baseline | Profile::Main | Profile::Extended, Level::L1_1) if constraint_set3 => order_of(Level::L1B),
		(_, level) => order_of(level),
	}
}

/// Whether a slice belongs to the picture being built: every field 7.4.1.2.4 says starts a new
/// primary picture when it differs matches.
fn same_picture(b: &Building, nal: NaluHeader, header: &SliceHeader, sps: &Arc<Sps>) -> bool {
	Arc::ptr_eq(&b.sps, sps)
		&& b.header.pps_id == header.pps_id
		&& b.header.frame_num == header.frame_num
		&& b.header.idr_pic_id == header.idr_pic_id
		&& b.header.pic_order_cnt_lsb == header.pic_order_cnt_lsb
		&& b.header.delta_pic_order_cnt == header.delta_pic_order_cnt
		&& b.header.delta_pic_order_cnt_bottom == header.delta_pic_order_cnt_bottom
		&& b.header.marking == header.marking
		&& (b.nal.ref_idc == 0) == (nal.ref_idc == 0)
}

/// Fails a slice outside the decoder's scope: anything but progressive 8-bit 4:2:0 with I, P,
/// and B slices in a Baseline, Main, or High profile sequence or an Extended one that keeps to
/// Constrained Baseline.
fn check_scope(sps: &Sps, header: &SliceHeader) -> Result<(), Error> {
	sps.check_decoder_scope()?;
	// constraint_set0_flag and constraint_set1_flag: the stream obeys both Baseline and Main
	// (7.4.2.1.1), which is Constrained Baseline (RFC 6184, Table 5).
	let constrained_baseline = sps.constraint_flags & 0xc0 == 0xc0;
	let profile = match sps.profile {
		Profile::Baseline | Profile::Main | Profile::High => true,
		Profile::Extended => constrained_baseline,
		_ => false,
	};
	if !profile || !matches!(header.slice_type, SliceType::I | SliceType::P | SliceType::B) {
		return Err(Error::Unsupported);
	}
	Ok(())
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use super::*;
	use crate::syntax::SpsBuilder;

	fn sps_nal(level: Level) -> Vec<u8> {
		let sps = SpsBuilder::new(Profile::High, level)
			.resolution(64, 64)
			.build()
			.unwrap();
		let mut annex_b = Vec::new();
		sps.write(3, &mut annex_b).unwrap();
		annex_b[4..].to_vec()
	}

	fn cycle(offsets: &[i32], top_to_bottom: i32) -> PicOrderCnt {
		PicOrderCnt::Cycle {
			delta_always_zero: true,
			offset_for_non_ref_pic: 0,
			offset_for_top_to_bottom_field: top_to_bottom,
			offset_for_ref_frame: offsets.to_vec(),
		}
	}

	/// The picture before a gap, a reference numbered `frame_num` with `FrameNumOffset` `offset`.
	fn after(frame_num: u32, offset: i64) -> Order {
		Order {
			prev_offset: offset,
			prev_frame_num: frame_num,
			prev_ref_frame_num: frame_num,
			..Order::default()
		}
	}

	/// A frame the gap implies may take any 32-bit field order count and no more, even one the
	/// sliding window evicts before the coded picture after the gap.
	#[test]
	fn gap_order_edges() {
		// From frame 0 to 3: implied frame 1 takes the cycle's first offset as its top count, and
		// frame 2 a small one.
		let check = |offsets: &[i32], bottom| check_gap(&cycle(offsets, bottom), &after(0, 0), 16, 3);
		assert_eq!(check(&[i32::MAX, -2147483645, 2], 0), Ok(()));
		assert_eq!(check(&[i32::MAX, -2147483645, 2], 1), Err(Error::Range));
		assert_eq!(check(&[i32::MIN, 2147483645, 2], 0), Ok(()));
		assert_eq!(check(&[i32::MIN, 2147483645, 2], -1), Err(Error::Range));

		// Type 2 counts 2 * absFrameNum; the last of 59,999 implied frames sits at the edge.
		let edge = (1i64 << 30) - 60_000;
		assert_eq!(check_gap(&PicOrderCnt::Decode, &after(0, edge), 65536, 60_000), Ok(()));
		assert_eq!(
			check_gap(&PicOrderCnt::Decode, &after(0, edge + 1), 65536, 60_000),
			Err(Error::Range)
		);
		// Type 0 gives implied frames no count.
		assert_eq!(
			check_gap(&PicOrderCnt::Lsb { log2_max_lsb: 4 }, &after(0, i64::MAX / 2), 16, 3),
			Ok(())
		);
	}

	#[test]
	fn configured_budget_applies_before_sps_and_to_extensions() {
		let budget = max_nal_bytes_for_level(Level::L3_1);
		assert_eq!(
			budget,
			Limits::new(Profile::High, false, Level::L3_1).unwrap().max_nal_bytes
		);
		for header in [0x06, 0x14] {
			let mut decoder = Decoder::with_config(Config {
				reorder: None,
				max_level: Level::L3_1,
			});
			let mut nal = vec![0; budget + 1];
			nal[0] = header;
			assert_eq!(decoder.unit(0).finish_with(&nal), Err(Error::Budget));
		}
	}

	#[test]
	fn configured_budget_returns_after_corrupt_sps_eviction() {
		let mut decoder = Decoder::with_config(Config {
			reorder: None,
			max_level: Level::L3_1,
		});
		let low = sps_nal(Level::L1);
		decoder.unit(0).finish_with(&low).unwrap();
		assert_eq!(decoder.parser.max_nal_bytes(), max_nal_bytes_for_level(Level::L1));

		let mut corrupt = low;
		corrupt.truncate(corrupt.len() - 1);
		assert!(decoder.unit(0).finish_with(&corrupt).is_err());
		assert_eq!(decoder.parser.max_nal_bytes(), max_nal_bytes_for_level(Level::L3_1));
	}

	#[test]
	fn over_level_sps_does_not_raise_configured_budget() {
		let mut decoder = Decoder::with_config(Config {
			reorder: None,
			max_level: Level::L3_1,
		});
		let high = sps_nal(Level::L5);
		assert_eq!(decoder.unit(0).finish_with(&high), Err(Error::MaxLevel));
		assert_eq!(decoder.parser.max_nal_bytes(), max_nal_bytes_for_level(Level::L3_1));
	}

	/// A stream that says it never reorders, by `max_num_reorder_frames` (Main CABAC) or picture
	/// order count type 2 (Baseline CAVLC), outputs each picture at its last macroblock: once
	/// its slice's bytes are pushed, before the unit finishes.
	#[test]
	fn outputs_at_last_macroblock() {
		for name in ["main_poc0_64x64_pattern_5f.h264", "seq_64x64_pattern_5f.h264"] {
			let data = std::fs::read(format!(
				"{}/tests/data/{name}",
				std::env::var("CARGO_MANIFEST_DIR").unwrap()
			))
			.unwrap();
			let mut decoder = Decoder::new();
			let mut stream = &data[..];
			let mut pictures = 0;
			let mut tag = 0;
			while let Some(nal) = crate::split_annex_b(&mut stream, data.len()).unwrap() {
				tag += 1;
				let slice = matches!(NaluType::new(nal[0]), NaluType::Slice | NaluType::SliceIdr);
				// Every piece but the last, which carries the last macroblock, leaves the picture
				// incomplete.
				let (head, last) = nal.split_at(nal.len() / 2);
				let mut unit = decoder.unit(tag);
				unit.push(head).unwrap();
				assert!(unit.next_picture().is_none(), "{name}: unit {tag} is half pushed");
				unit.push(last).unwrap();
				if slice {
					let picture = unit
						.next_picture()
						.unwrap_or_else(|| panic!("{name}: unit {tag} is out"));
					assert_eq!(picture.tag(), tag, "{name}");
					pictures += 1;
				}
				unit.finish().unwrap();
				assert!(decoder.next_picture().is_none(), "{name}: unit {tag} left nothing");
			}
			decoder.flush().unwrap();
			assert!(decoder.next_picture().is_none(), "{name}: the flush leaves nothing");
			assert_eq!(pictures, 5, "{name}");
		}
	}

	/// A handle dropped without `finish` ends its unit, and one leaked with `mem::forget` is
	/// ended by the next `unit`, so no unit's bytes join another's.
	#[test]
	fn handles_end_units() {
		// Every picture is IDR, so the damaged half before each costs it nothing.
		let name = "idr_64x64_blue_2f.h264";
		let data = std::fs::read(format!(
			"{}/tests/data/{name}",
			std::env::var("CARGO_MANIFEST_DIR").unwrap()
		))
		.unwrap();
		let mut decoder = Decoder::new();
		let mut stream = &data[..];
		let mut pictures = 0;
		while let Some(nal) = crate::split_annex_b(&mut stream, data.len()).unwrap() {
			// Half a unit, left open.
			let mut leaked = decoder.unit(0);
			leaked.push(&nal[..nal.len() / 2]).unwrap();
			std::mem::forget(leaked);

			let mut unit = decoder.unit(1);
			unit.push(nal).unwrap();
			drop(unit);
			while decoder.next_picture().is_some() {
				pictures += 1;
			}
		}
		decoder.flush().unwrap();
		while decoder.next_picture().is_some() {
			pictures += 1;
		}
		assert_eq!(pictures, 2);
	}

	/// Checking only a gap's first and last cycle of frames agrees with checking every frame.
	#[test]
	fn gap_order_matches_every_frame() {
		let mut seed = 0x9e37_79b9_7f4a_7c15u64;
		let mut next = |n: u64| {
			seed ^= seed << 13;
			seed ^= seed >> 7;
			seed ^= seed << 17;
			seed % n
		};
		let (mut ok, mut err) = (0, 0);
		for _ in 0..20_000 {
			let max = 1u32 << (4 + next(5));
			let len = next(5) as usize;
			let offsets: Vec<i32> = (0..len)
				.map(|_| (next(1 << 30) as i64 - (1 << 29)) as i32 * 2)
				.collect();
			let pic_order_cnt = if next(4) == 0 {
				PicOrderCnt::Decode
			} else {
				cycle(&offsets, (next(1 << 30) as i64 - (1 << 29)) as i32)
			};
			let prev = next(u64::from(max)) as u32;
			let mut frame_num = next(u64::from(max)) as u32;
			if frame_num == prev || frame_num == (prev + 1) % max {
				frame_num = (prev + 2) % max;
			}
			let offset = if matches!(pic_order_cnt, PicOrderCnt::Decode) {
				next(1 << 30) as i64
			} else {
				i64::from(max) * next(3) as i64
			};
			let order = after(prev, offset);
			let first = (prev + 1) % max;
			let steps = (frame_num + max - first) % max;
			let every =
				(0..steps).try_for_each(|k| inferred_order(&pic_order_cnt, &order, max, (first + k) % max).map(drop));
			let windowed = check_gap(&pic_order_cnt, &order, max, frame_num);
			assert_eq!(
				windowed, every,
				"{pic_order_cnt:?} after {prev} up to {frame_num} of {max}, offset {offset}"
			);
			if every.is_ok() {
				ok += 1;
			} else {
				err += 1;
			}
		}
		assert!(ok > 1000 && err > 1000, "{ok} in range, {err} out");
	}
}
