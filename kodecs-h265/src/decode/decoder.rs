//! [`Decoder`]: thin safe `Arc` frame-pool and output shell over [`api::Decoder`].

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

pub use crate::api::DecodeError;
use crate::dpb::{self, MAX_FRAMES};
use crate::{ParseError, Rect, api};

/// The largest NAL unit a [`Decoder`] takes: far more than any picture of level 6.2 needs.
#[cfg(test)]
pub(super) const MAX_NAL_BYTES: usize = 1 << 26;

const SLOTS: usize = MAX_FRAMES + 1;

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

impl AccessUnit {
	fn from_api(unit: api::AccessUnit) -> Self {
		Self {
			picture: unit.picture,
			lost: unit.lost,
		}
	}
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
	frame: Arc<api::InterFrame>,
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
			let layout = self.frame.layout(component != 0);
			let (stride, padding) = (layout.stride() as usize, layout.padding() as usize);
			let origin = padding * stride + padding;
			let start = origin + top * stride + left;
			PlaneRef {
				data: &self.frame.component(component)[start..start + (height - 1) * stride + width],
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
	core: Box<api::Decoder>,
	/// Frame pool for the active grid. The back holds the current picture; only an exclusive `Arc` is writable.
	frames: VecDeque<Arc<api::InterFrame>>,
	/// Shared handles for the 17 DPB slots owned by `core`.
	dpb_frames: Box<[Option<Arc<api::InterFrame>>; SLOTS]>,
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
			core: Box::new(api::Decoder::new()),
			frames: VecDeque::new(),
			dpb_frames: Default::default(),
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
		match self.core.start_access_unit(annex_b, tag) {
			api::StartAction::Done(result, ops) => {
				self.apply_ops(ops);
				result.map(AccessUnit::from_api)
			}
			api::StartAction::NeedFrame { poc, reset_pool } => {
				if reset_pool {
					self.frames.clear();
				}
				if let Err(error) = self.acquire_frame(poc) {
					let (result, ops) = self.core.finish_after_frame_error(annex_b, error);
					self.apply_ops(ops);
					return result.map(AccessUnit::from_api);
				}
				let target = self
					.frames
					.back_mut()
					.and_then(Arc::get_mut)
					.ok_or(DecodeError::Incomplete)?;
				let mut refs = api::FrameSlots::empty();
				for (slot, frame) in self.dpb_frames.iter().enumerate() {
					if let Some(frame) = frame {
						refs = refs.with(slot, frame);
					}
				}
				let (result, ops) = self.core.finish_access_unit(annex_b, target, &refs);
				self.apply_ops(ops);
				result.map(AccessUnit::from_api)
			}
		}
	}

	fn acquire_frame(&mut self, poc: i32) -> Result<(), ParseError> {
		if let Some((index, frame)) = self
			.frames
			.iter_mut()
			.enumerate()
			.find_map(|(i, frame)| Arc::get_mut(frame).map(|frame| (i, frame)))
		{
			frame.restart(poc);
			let last = self.frames.len() - 1;
			self.frames.swap(index, last);
		} else {
			if self.frames.len() < MAX_FRAMES + 2 {
				self.frames.try_reserve(1).map_err(|_| ParseError::OutOfMemory)?;
			}
			let frame = self.core.new_frame(poc)?;
			if self.frames.len() == MAX_FRAMES + 2 {
				self.frames.pop_front();
			}
			self.frames.push_back(Arc::new(frame));
		}
		Ok(())
	}

	fn apply_ops(&mut self, ops: api::CommitOps) {
		for output in &ops.outputs[..ops.len] {
			let frame = match output.source {
				api::OutputSource::Current => self.frames.back().cloned(),
				api::OutputSource::DpbSlot(slot) => self.dpb_frames[usize::from(slot)].clone(),
			};
			if let Some(frame) = frame {
				self.out.push_back(DecodedPicture {
					frame,
					shown: output.shown,
					tag: output.tag,
				});
			}
		}
		if let Some(slot) = ops.stored_slot {
			self.dpb_frames[usize::from(slot)] = self.frames.back().cloned();
		}
		for (slot, handle) in self.dpb_frames.iter_mut().enumerate() {
			if ops.live_mask & (1u32 << slot) == 0 {
				*handle = None;
			}
		}
	}

	/// The next picture in output order, if one is ready, borrowed until the next call.
	pub fn next_picture(&mut self) -> Option<&DecodedPicture> {
		self.shown = self.out.pop_front();
		self.shown.as_ref()
	}

	/// Ends the stream, releasing every picture held for output to [`next_picture`](Self::next_picture). Another may follow, and
	/// has to start with an IRAP picture.
	pub fn flush(&mut self) {
		let ops = self.core.flush();
		self.apply_ops(ops);
		self.frames.truncate(2);
	}
}

impl Default for Decoder {
	fn default() -> Self {
		Self::new()
	}
}
