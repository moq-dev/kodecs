//! Adapt the shared codec parsers, public types and driver buffers to the policy core.
use crate::{Codec, Error, FrameRate, Mode, Nv12Frame, RateControl, SLICE_LIMIT, api};
use kodecs_h265::{Nalu, SpsMetadata, Units};
use std::{mem::MaybeUninit, num::NonZeroU32, ops::Deref};

pub(crate) use api::{Interlace, Knob, Timestamps};

const INVALID: Error = Error::Driver("encoder output is not an Annex B picture");

// Visit in place. Units skips damaged headers, so check the consumed bytes
// against each returned NAL and also check what remains after the last one.
pub(crate) fn h265_units<'a>(
	stream: &'a [u8],
	mut visit: impl FnMut(Nalu<'a>) -> Result<(), Error>,
) -> Result<(), Error> {
	let mut units = Units::new(stream);
	loop {
		let start = stream.len() - units.left();
		let unit = units.next(stream.len()).map_err(|_| INVALID)?;
		let read = &stream[start..stream.len() - units.left()];
		if !api::hevc_read(read, unit.as_ref().map(Nalu::data)) {
			return Err(INVALID);
		}
		let Some(unit) = unit else { return Ok(()) };
		visit(unit)?;
	}
}

pub(crate) fn is_keyframe(codec: Codec, mut bytes: &[u8]) -> Result<bool, Error> {
	let mut key = None;
	match codec {
		Codec::H264 => {
			api::prefix(bytes).map_err(|_| INVALID)?.ok_or(INVALID)?;
			let max = bytes.len();
			while let Some(unit) = kodecs_h264::split_annex_b(&mut bytes, max).map_err(|_| INVALID)? {
				let nal = kodecs_h264::Nalu::new(unit, max).map_err(|_| INVALID)?;
				key = api::avc_slice(key, nal.header.type_.value());
			}
		}
		Codec::H265 => h265_units(bytes, |unit| {
			key = api::hevc_slice(key, unit.layer(), unit.is_slice(), unit.is_irap()).map_err(|_| INVALID)?;
			Ok(())
		})?,
	}
	key.ok_or(INVALID)
}

/// Rate-control modes the MFT lists.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Modes {
	pub peak_constrained_vbr: bool,
	pub cbr: bool,
}

pub(crate) fn select_mode(request: RateControl, listed: Option<Modes>) -> Result<Mode, Error> {
	let listed = listed.map(|m| (m.peak_constrained_vbr, m.cbr));
	match api::select_mode(matches!(request, RateControl::Capped(_)), listed) {
		Some(true) => Ok(Mode::PeakConstrainedVbr),
		Some(false) => Ok(Mode::Cbr),
		None => Err(Error::Unsupported("the MFT lists no usable rate-control mode")),
	}
}

pub(crate) fn buffer_floor(vendor: Option<&str>, codec: Codec, width: NonZeroU32, height: NonZeroU32) -> NonZeroU32 {
	let vendor = vendor.unwrap_or_default().as_bytes();
	NonZeroU32::new(api::buffer_floor(
		vendor,
		codec == Codec::H265,
		width.get(),
		height.get(),
	))
	.expect("positive floor")
}

pub(crate) fn buffer_bytes(bitrate: NonZeroU32, rate: FrameRate, floor: NonZeroU32) -> NonZeroU32 {
	NonZeroU32::new(api::buffer_bytes(
		bitrate.get(),
		rate.numerator.get(),
		rate.denominator.get(),
		floor.get(),
	))
	.expect("at least the positive floor")
}

pub(crate) fn holds_picture(bytes: NonZeroU32, bitrate: NonZeroU32, rate: FrameRate) -> bool {
	api::holds_picture(bytes.get(), bitrate.get(), rate.numerator.get(), rate.denominator.get())
}

/// One property change, with the value that undoes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Write {
	pub knob: Knob,
	pub value: NonZeroU32,
	pub previous: NonZeroU32,
}

pub(crate) struct Writes {
	entries: [Write; 3],
	len: usize,
}

impl Deref for Writes {
	type Target = [Write];

	fn deref(&self) -> &[Write] {
		&self.entries[..self.len]
	}
}

pub(crate) fn retune(
	mode: Mode,
	current: NonZeroU32,
	target: NonZeroU32,
	buffer: Option<NonZeroU32>,
	rate: FrameRate,
	floor: NonZeroU32,
) -> Writes {
	let (entries, len) = api::retune(
		mode == Mode::PeakConstrainedVbr,
		current.get(),
		target.get(),
		buffer.map(NonZeroU32::get),
		buffer_bytes(target, rate, floor).get(),
	);
	Writes {
		entries: entries.map(|write| Write {
			knob: write.knob,
			value: NonZeroU32::new(write.value).expect("nonzero target property"),
			previous: NonZeroU32::new(write.previous).expect("nonzero current property"),
		}),
		len,
	}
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
			let (error, unknown) = match refusal {
				Refusal::Unchanged(error) => (error, false),
				Refusal::Unknown(error) => (error, true),
			};
			let restored = writes[..api::rollback(index + 1, unknown)]
				.iter()
				.rev()
				.all(|made| set(made.knob, made.previous).is_ok());
			return Err(Refused { error, restored });
		}
	}
	Ok(())
}

pub(crate) fn check_qp(qp: u8, range: Option<(u32, u32)>) -> Result<(), Error> {
	api::accepts_qp(qp, range)
		.then_some(())
		.ok_or(Error::Unsupported("QP bound outside the range the MFT accepts"))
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

pub(crate) fn crop(coded: (u32, u32), aperture: Option<(i64, i64, i64, i64)>) -> Result<Crop, Error> {
	let rect = api::crop(coded.0, coded.1, aperture).map_err(|error| match error {
		api::ApertureError::Outside => Error::Driver("decoder reported an unusable picture size"),
		api::ApertureError::Odd => Error::Unsupported("NV12 cannot crop to odd edges"),
	})?;
	Ok(Crop {
		coded,
		x: rect.x,
		y: rect.y,
		width: NonZeroU32::new(rect.width).expect("positive aperture width"),
		height: NonZeroU32::new(rect.height).expect("positive aperture height"),
	})
}

impl Crop {
	pub fn stride(&self, default: Option<u32>) -> Result<usize, Error> {
		api::stride(self.coded.0, default)
			.map(|n| n as usize)
			.ok_or(Error::Driver("decoder reported a negative NV12 stride"))
	}

	pub fn pack(&self, coded: &[u8], stride: usize) -> Result<Vec<u8>, Error> {
		let rect = api::Rect {
			x: self.x,
			y: self.y,
			width: self.width.get(),
			height: self.height.get(),
		};
		let plan = api::rows(
			self.coded.0,
			self.coded.1,
			rect,
			stride as u64,
			SLICE_LIMIT,
			coded.len() as u64,
		)
		.ok_or(Error::Driver("decoded picture has an unexpected size"))?;
		let mut out = Vec::new();
		out.try_reserve_exact(plan.bytes as usize)
			.map_err(|_| Error::Driver("cannot allocate decoded picture"))?;
		for row in (plan.y..plan.y_end).chain(plan.uv..plan.uv_end) {
			let start = row as usize * stride;
			out.extend_from_slice(&coded[start + plan.left as usize..start + plan.right as usize]);
		}
		debug_assert_eq!(out.len(), plan.bytes as usize);
		Ok(out)
	}
}

const SINGLE_FIELD: Error = Error::Unsupported("the decoder outputs single fields");

impl Interlace {
	pub fn new(mode: Option<u32>) -> Result<Self, Error> {
		api::interlace(mode).map_err(|error| match error {
			api::FieldError::Single => SINGLE_FIELD,
			api::FieldError::Unknown => Error::Unsupported("the decoder outputs an unknown interlace mode"),
		})
	}

	pub fn picture(self, interlaced: Option<u32>, single_field: Option<u32>) -> Result<bool, Error> {
		api::picture(self, interlaced, single_field).ok_or(SINGLE_FIELD)
	}
}

pub(crate) fn refuse_fields(access_unit: &[u8]) -> Result<(), Error> {
	const INVALID: Error = Error::Invalid("unreadable H.265 parameter sets");
	let mut units = Units::new(access_unit);
	while let Some(unit) = units.next(access_unit.len()).map_err(|_| INVALID)? {
		if api::base_sps(unit.kind(), unit.layer()) {
			let sps = SpsMetadata::parse(&unit).map_err(|_| INVALID)?;
			let vui = sps.vui.map(|vui| vui.map(|v| v.field_seq_flag)).map_err(|_| ());
			api::sequence(vui).map_err(|error| match error {
				api::FieldError::Unknown => INVALID,
				api::FieldError::Single => Error::Unsupported("H.265 stream codes single fields"),
			})?;
		}
	}
	Ok(())
}

impl Default for Timestamps {
	fn default() -> Self {
		Self::new()
	}
}
