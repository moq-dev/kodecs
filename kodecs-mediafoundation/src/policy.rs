//! Decisions that need no Windows API.
use crate::{Codec, Error, FrameRate, Mode, Nv12Frame, RateControl, nv12_extent};
use kodecs_h264::NaluType;
use kodecs_h265::{Nalu, SpsMetadata, Units};
use std::{collections::VecDeque, mem::MaybeUninit, num::NonZeroU32};

/// Frames of the bitrate the rate controller may buffer. A second of buffer
/// would let a busy second after a still one run that far over the bitrate.
const BUFFER_FRAMES: u32 = 3;

const INVALID: Error = Error::Driver("encoder output is not an Annex B picture");

/// The units of an H.265 access unit. [`Units`] skips those with a damaged header, so this fails
/// unless each start code leads to the unit it returns and only zeros follow the last.
pub(crate) fn h265_units(stream: &[u8]) -> Result<Vec<Nalu<'_>>, Error> {
	let mut units = Units::new(stream);
	let mut found = Vec::new();
	loop {
		let start = stream.len() - units.left();
		let unit = units.next(stream.len()).map_err(|_| INVALID)?;
		let read = &stream[start..stream.len() - units.left()];
		match (unit, read.iter().position(|&byte| byte != 0)) {
			(None, None) => return Ok(found),
			(Some(unit), Some(zeros @ 2..)) if read[zeros] == 1 && read[zeros + 1..].starts_with(unit.data()) => {
				found.push(unit);
			}
			_ => return Err(INVALID),
		}
	}
}

/// Whether an Annex B access unit holds an AVC IDR or HEVC IRAP picture. Reads
/// only NAL headers, and fails unless it holds a slice and every NAL unit has a
/// valid header in the base layer.
pub(crate) fn is_keyframe(codec: Codec, mut bytes: &[u8]) -> Result<bool, Error> {
	let mut key = None;
	let mut slice = |starts: bool| key = Some(key.unwrap_or(false) || starts);
	match codec {
		Codec::H264 => {
			// The splitter skips whatever comes before a start code, but only zeros may.
			let zeros = bytes.iter().take_while(|&&byte| byte == 0).count();
			if zeros < 2 || bytes.get(zeros) != Some(&1) {
				return Err(INVALID);
			}
			let max = bytes.len();
			while let Some(unit) = kodecs_h264::split_annex_b(&mut bytes, max).map_err(|_| INVALID)? {
				match kodecs_h264::Nalu::new(unit, max).map_err(|_| INVALID)?.header.type_ {
					NaluType::SliceIdr => slice(true),
					NaluType::Slice | NaluType::SliceDpa | NaluType::SliceDpb | NaluType::SliceDpc => slice(false),
					_ => {}
				}
			}
		}
		Codec::H265 => {
			for unit in h265_units(bytes)? {
				if unit.layer() != 0 {
					return Err(INVALID);
				}
				if unit.is_slice() {
					slice(unit.is_irap());
				}
			}
		}
	}
	key.ok_or(INVALID)
}

/// Rate-control modes the MFT lists.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Modes {
	pub peak_constrained_vbr: bool,
	pub cbr: bool,
}

/// Pick the mode from what the MFT lists rather than from whether setting it
/// succeeds: Microsoft's H.265 MFT runs CBR when asked for a mode it lacks.
/// Listing is optional, so an MFT that lists nothing gets CBR.
pub(crate) fn select_mode(request: RateControl, listed: Option<Modes>) -> Result<Mode, Error> {
	match (request, listed) {
		(RateControl::Capped(_), Some(modes)) if modes.peak_constrained_vbr => Ok(Mode::PeakConstrainedVbr),
		(_, Some(modes)) if !modes.cbr => Err(Error::Unsupported("the MFT lists no usable rate-control mode")),
		_ => Ok(Mode::Cbr),
	}
}

/// The least rate buffer, in bytes, to give `vendor`'s MFT. `vendor` is its
/// `MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`.
///
/// Intel's MFTs end the session where others overshoot, as measured on driver
/// 32.0.101.9033:
///
/// - H.265 fails on a picture larger than the buffer. Noise can overrun one of
///   half a byte per pixel, while more than three quarters rescues nothing else.
///   That is half of raw 4:2:0, the least compression any H.265 level allows.
/// - H.264 fits pictures to the buffer, but needs 2,000 bytes at low bitrates.
///
/// Other vendors get no floor. NVIDIA's MFTs need none, and one this large would
/// let them run at twice the bitrate for a second.
pub(crate) fn buffer_floor(vendor: Option<&str>, codec: Codec, width: NonZeroU32, height: NonZeroU32) -> NonZeroU32 {
	let bytes = match (vendor, codec) {
		(Some("VEN_8086"), Codec::H264) => 2_000,
		(Some("VEN_8086"), Codec::H265) => (width.get() / 2).saturating_mul(height.get() / 2).saturating_mul(3),
		_ => 1,
	};
	NonZeroU32::new(bytes).unwrap_or(NonZeroU32::MIN)
}

/// [`BUFFER_FRAMES`] of `bitrate` in bytes, but at least `floor`.
pub(crate) fn buffer_bytes(bitrate: NonZeroU32, rate: FrameRate, floor: NonZeroU32) -> NonZeroU32 {
	let bits = u128::from(bitrate.get()) * u128::from(BUFFER_FRAMES) * u128::from(rate.denominator.get());
	let bytes = bits / (8 * u128::from(rate.numerator.get()));
	NonZeroU32::new(u32::try_from(bytes).unwrap_or(u32::MAX)).map_or(floor, |bytes| bytes.max(floor))
}

/// A rate-control property that a new bitrate changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Knob {
	Mean,
	Peak,
	Buffer,
}

/// One property change, with the value that undoes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Write {
	pub knob: Knob,
	pub value: NonZeroU32,
	pub previous: NonZeroU32,
}

/// The writes that move the MFT from `current` to `target`. `buffer` is the rate
/// buffer in effect if the MFT lets it change now, and never goes below `floor`.
///
/// In between, the mean never passes the peak, and the buffer never holds fewer
/// frames than at either end. Intel's H.265 MFT refuses pictures otherwise.
pub(crate) fn retune(
	mode: Mode,
	current: NonZeroU32,
	target: NonZeroU32,
	buffer: Option<NonZeroU32>,
	rate: FrameRate,
	floor: NonZeroU32,
) -> Vec<Write> {
	if target == current {
		return Vec::new();
	}
	let bitrate = |knob| Write {
		knob,
		value: target,
		previous: current,
	};
	let peak = (mode == Mode::PeakConstrainedVbr).then(|| bitrate(Knob::Peak));
	let value = buffer_bytes(target, rate, floor);
	let buffer = buffer.filter(|&previous| previous != value).map(|previous| Write {
		knob: Knob::Buffer,
		value,
		previous,
	});
	let mut writes: Vec<Write> = [Some(bitrate(Knob::Mean)), peak, buffer]
		.into_iter()
		.flatten()
		.collect();
	if target > current {
		writes.reverse();
	}
	writes
}

/// Whether a buffer of `bytes` holds an average picture. One that does not caps
/// the stream below `bitrate`.
pub(crate) fn holds_picture(bytes: NonZeroU32, bitrate: NonZeroU32, rate: FrameRate) -> bool {
	let bits = |value: NonZeroU32, scale: NonZeroU32| u128::from(value.get()) * u128::from(scale.get());
	bits(bitrate, rate.denominator) <= 8 * bits(bytes, rate.numerator)
}

/// Why a write failed, and what it left behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal<E> {
	/// The property keeps its value.
	Unchanged(E),
	/// The property may hold any value, so it needs undoing too.
	Unknown(E),
}

/// The error of the write the MFT refused, and whether going back worked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refused<E> {
	pub error: E,
	pub restored: bool,
}

/// Make every write, or once one is refused undo those that may have landed,
/// newest first.
pub(crate) fn apply<E>(
	writes: &[Write],
	mut set: impl FnMut(Knob, NonZeroU32) -> Result<(), Refusal<E>>,
) -> Result<(), Refused<E>> {
	for (index, write) in writes.iter().enumerate() {
		if let Err(refusal) = set(write.knob, write.value) {
			let (error, landed) = match refusal {
				Refusal::Unchanged(error) => (error, index),
				Refusal::Unknown(error) => (error, index + 1),
			};
			let restored = writes[..landed]
				.iter()
				.rev()
				.all(|made| set(made.knob, made.previous).is_ok());
			return Err(Refused { error, restored });
		}
	}
	Ok(())
}

/// Refuse a requested QP bound outside the range the MFT advertises.
pub(crate) fn check_qp(qp: u8, range: Option<(u32, u32)>) -> Result<(), Error> {
	match range {
		Some((min, max)) if !(min..=max).contains(&u32::from(qp)) => {
			Err(Error::Unsupported("QP bound outside the range the MFT accepts"))
		}
		_ => Ok(()),
	}
}

/// A validated picture's rows without their padding, which together are packed NV12.
pub(crate) fn nv12_rows(frame: Nv12Frame<'_>) -> impl Iterator<Item = &[u8]> {
	let (width, height) = (frame.width.get() as usize, frame.height.get() as usize);
	let rows = frame.data.chunks(frame.stride).take(height + height / 2);
	rows.map(move |row| &row[..width])
}

/// Write `parts` one after another over `out`. Succeeds only once every byte is
/// initialized, so the caller may then hand the memory to code that reads it.
pub(crate) fn fill<'a>(
	mut out: &mut [MaybeUninit<u8>],
	parts: impl IntoIterator<Item = &'a [u8]>,
) -> Result<(), Error> {
	const MISMATCH: Error = Error::Invalid("input does not fill its Media Foundation buffer");
	for part in parts {
		let (to, rest) = out.split_at_mut_checked(part.len()).ok_or(MISMATCH)?;
		for (to, &from) in to.iter_mut().zip(part) {
			to.write(from);
		}
		out = rest;
	}
	if !out.is_empty() {
		return Err(MISMATCH);
	}
	Ok(())
}

/// The visible part of a decoder's coded picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Crop {
	pub coded: (u32, u32),
	pub x: u32,
	pub y: u32,
	pub width: NonZeroU32,
	pub height: NonZeroU32,
}

/// Crop the coded size to the `(x, y, width, height)` display aperture, if the
/// stream has one. The stream is untrusted, and copying a region outside the
/// texture reports nothing, so a bad aperture fails here.
pub(crate) fn crop(coded: (u32, u32), aperture: Option<(i64, i64, i64, i64)>) -> Result<Crop, Error> {
	const INVALID: Error = Error::Driver("decoder reported an unusable picture size");
	let (x, y, width, height) = aperture.unwrap_or((0, 0, coded.0.into(), coded.1.into()));
	let [x, y, width, height] = [x, y, width, height].map(|value| u32::try_from(value).map_err(|_| INVALID));
	let (x, y, width, height) = (x?, y?, width?, height?);
	let fits = |at: u32, len: u32, limit: u32| at.checked_add(len).is_some_and(|end| end <= limit);
	if !fits(x, width, coded.0) || !fits(y, height, coded.1) {
		return Err(INVALID);
	}
	if [x, y, width, height].iter().any(|value| value % 2 != 0) {
		return Err(Error::Unsupported("NV12 cannot crop to odd edges"));
	}
	Ok(Crop {
		coded,
		x,
		y,
		width: NonZeroU32::new(width).ok_or(INVALID)?,
		height: NonZeroU32::new(height).ok_or(INVALID)?,
	})
}

impl Crop {
	/// Bytes between coded rows, from an `MF_MT_DEFAULT_STRIDE`. That is signed,
	/// and negative for the bottom-up pictures NV12 does not have.
	pub fn stride(&self, default: Option<u32>) -> Result<usize, Error> {
		let stride = default.map_or(Ok(self.coded.0 as usize), |stride| {
			usize::try_from(stride.cast_signed())
		});
		stride.map_err(|_| Error::Driver("decoder reported a negative NV12 stride"))
	}

	/// Copy the visible picture out of coded NV12 whose rows are `stride` bytes
	/// apart. Only the last row's padding may be missing.
	pub fn pack(&self, coded: &[u8], stride: usize) -> Result<Vec<u8>, Error> {
		const INVALID: Error = Error::Driver("decoded picture has an unexpected size");
		let rows = self.coded.1 as usize;
		let least = nv12_extent(self.coded.0, self.coded.1, stride).map_err(|_| INVALID)?;
		if !(least..=stride.saturating_mul(rows + rows / 2)).contains(&coded.len()) {
			return Err(INVALID);
		}
		let (x, y) = (self.x as usize, self.y as usize);
		let (width, height) = (self.width.get() as usize, self.height.get() as usize);
		// UV rows are as wide as Y rows and half as many, below all coded Y rows.
		let luma = y..y + height;
		let chroma = rows + y / 2..rows + (y + height) / 2;
		Ok(luma
			.chain(chroma)
			.flat_map(|row| &coded[row * stride + x..][..width])
			.copied()
			.collect())
	}
}

/// How the negotiated output type lays out fields.
///
/// Microsoft's H.264 MFT negotiates `MixedInterlaceOrProgressive` for every stream
/// and marks each sample. Its H.265 MFT names no mode and marks every sample
/// progressive, even single fields, which [`refuse_fields`] catches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Interlace {
	/// Every picture is two woven fields.
	Woven,
	/// Each sample says, and is progressive if it does not.
	PerSample,
}

impl Interlace {
	/// Classify an `MF_MT_INTERLACE_MODE`, refusing single fields: they are half
	/// the height of the picture.
	pub fn new(mode: Option<u32>) -> Result<Self, Error> {
		match mode {
			// Absent, `Unknown`, `Progressive` and `MixedInterlaceOrProgressive`.
			None | Some(0 | 2 | 7) => Ok(Self::PerSample),
			// `FieldInterleavedUpperFirst` and `FieldInterleavedLowerFirst`.
			Some(3 | 4) => Ok(Self::Woven),
			// `FieldSingleUpper` and `FieldSingleLower`.
			Some(5 | 6) => Err(SINGLE_FIELD),
			Some(_) => Err(Error::Unsupported("the decoder outputs an unknown interlace mode")),
		}
	}

	/// Whether a picture is interlaced, from its `MFSampleExtension_Interlaced` and
	/// `MFSampleExtension_SingleField`. Either the type or the sample can mark it,
	/// so a contradiction counts as interlaced.
	pub fn picture(self, interlaced: Option<u32>, single_field: Option<u32>) -> Result<bool, Error> {
		if single_field.is_some_and(|value| value != 0) {
			return Err(SINGLE_FIELD);
		}
		Ok(self == Self::Woven || interlaced.is_some_and(|value| value != 0))
	}
}

const SINGLE_FIELD: Error = Error::Unsupported("the decoder outputs single fields");

/// Refuse an H.265 access unit whose SPS says each picture is one field. The MFT
/// would return those as half-height pictures without a mark. An SPS that cannot
/// be read could say so too.
pub(crate) fn refuse_fields(access_unit: &[u8]) -> Result<(), Error> {
	const SPS: u8 = 33;
	const INVALID: Error = Error::Invalid("unreadable H.265 parameter sets");
	let mut units = Units::new(access_unit);
	while let Some(unit) = units.next(access_unit.len()).map_err(|_| INVALID)? {
		// The MFT decodes only the base layer.
		if unit.kind() != SPS || unit.layer() != 0 {
			continue;
		}
		let sps = SpsMetadata::parse(&unit).map_err(|_| INVALID)?;
		if sps.vui.map_err(|_| INVALID)?.is_some_and(|vui| vui.field_seq_flag) {
			return Err(Error::Unsupported("H.265 stream codes single fields"));
		}
	}
	Ok(())
}

/// Pairs the sample times an MFT echoes with the caller's timestamps.
#[derive(Debug, Default)]
pub(crate) struct Timestamps(VecDeque<(i64, u64)>);

impl Timestamps {
	/// An access unit that yields no picture never leaves on its own. AVC and HEVC
	/// let a decoder hold at most 16 pictures, so an entry this far back is one of those.
	const LIMIT: usize = 256;

	pub fn submit(&mut self, sample_time: i64, timestamp: u64) {
		if self.0.len() == Self::LIMIT {
			self.0.pop_front();
		}
		self.0.push_back((sample_time, timestamp));
	}

	pub fn contains(&self, sample_time: i64) -> bool {
		self.0.iter().any(|&(time, _)| time == sample_time)
	}

	/// Remove and return the timestamp submitted with `sample_time`, or the oldest
	/// if the MFT echoed no known time.
	pub fn take(&mut self, sample_time: Option<i64>) -> Option<u64> {
		let known = sample_time.and_then(|sample| self.0.iter().position(|&(time, _)| time == sample));
		self.0.remove(known.unwrap_or(0)).map(|(_, timestamp)| timestamp)
	}

	/// Forget the pictures an encoder dropped, on taking the output submitted with
	/// `sample_time` and decoded at `decode_time`. Later outputs decode later still,
	/// and none is shown before it decodes, so nothing earlier can follow.
	pub fn prune(&mut self, sample_time: i64, decode_time: i64) {
		// A decode time past its own picture's is no such clock.
		if decode_time <= sample_time {
			self.0.retain(|&(time, _)| time >= decode_time);
		}
	}

	pub fn clear(&mut self) {
		self.0.clear();
	}
}
