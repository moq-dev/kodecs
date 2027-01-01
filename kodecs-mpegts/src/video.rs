//! PES-independent access-unit ownership for the TS importer.
//!
//! This assembler owns PES stamps at the byte where an AU begins. The public
//! elementary splitters keep their caller-supplied complete-frame timestamp mode.

use crate::engine::{self, AssemblyError, Boundary, DescriptorError, Header, NalAction, Pictures};
use crate::error::{Error, Result, malformed};
use crate::pes::{Pes, Retained};
use crate::work::work;
use bytes::{Buf, Bytes, BytesMut};
pub use timing::Clock;
pub use timing::Timestamp;

const START_CODE: Bytes = Bytes::from_static(&[0, 0, 0, 1]);

fn assembly_error(error: AssemblyError) -> Error {
	match error {
		AssemblyError::MissingCode => malformed!("missing Annex B start code"),
		AssemblyError::InvalidCode => malformed!("invalid Annex B start code"),
		AssemblyError::Unassigned => malformed!("unassigned Annex B start code"),
		AssemblyError::MissingSpan => malformed!("missing PES span"),
		AssemblyError::MissingStart => malformed!("missing picture start"),
		AssemblyError::OutOfMemory => Error::OutOfMemory,
	}
}

#[derive(Clone, Copy)]
#[non_exhaustive]
/// Codec whose Annex B byte stream is being assembled.
pub enum Codec {
	/// H.264 video.
	Avc,
	/// H.265 video.
	Hevc,
}

impl Codec {
	/// Whether this NAL begins a picture or its leading non-VCL data
	/// (H.264 7.4.1.2.3, H.265 7.4.2.4.4 and F.7.4.2.4.4), and whether it is a slice.
	fn boundary(self, nal: &[u8]) -> Result<(bool, bool)> {
		match self {
			Self::Avc => kodecs_h264::au_boundary(nal).map_err(|err| malformed!("invalid AVC NAL boundary: {err}")),
			Self::Hevc => kodecs_h265::au_boundary(nal).map_err(|err| malformed!("invalid HEVC NAL boundary: {err}")),
		}
	}
}

/// A complete access unit retaining its share of the program budget.
pub struct Unit {
	/// Annex B NAL units in decoding order.
	pub data: Bytes,
	/// Explicit presentation timestamp, when available.
	pub pts: Option<Timestamp>,
	/// Signalled reorder delay in 90 kHz ticks.
	pub reorder: Option<u64>,
	/// Whether the unit ends the coded sequence.
	pub end_sequence: bool,
	// Charges remain live while the caller parses and publishes this AU.
	_retained: Retained,
}

mod timing;

/// Incremental Annex B access-unit assembler for one elementary stream.
pub struct Assembly {
	/// Timing state for the next emitted unit.
	pub clock: timing::Clock,
	codec: Codec,
	tail: BytesMut,
	pictures: Pictures,
	current: BytesMut,
	retained: Option<Retained>,
}

/// The bytes of `tail` between offsets that the core found in it.
fn staged(tail: &[u8], range: impl std::slice::SliceIndex<[u8], Output = [u8]>) -> Result<&[u8]> {
	tail.get(range).ok_or_else(|| malformed!("missing Annex B start code"))
}

impl Assembly {
	/// Begin a new elementary stream.
	pub fn new(codec: Codec) -> Self {
		Self {
			clock: timing::Clock::default(),
			codec,
			tail: BytesMut::new(),
			pictures: Pictures::new(matches!(codec, Codec::Hevc)),
			current: BytesMut::new(),
			retained: None,
		}
	}

	/// Transfer a PES or PES fragment and its reservation into this assembler.
	pub fn push(&mut self, pending: Pes) -> Result<()> {
		if pending.data.is_empty() {
			return Ok(());
		}
		if let Some(retained) = &mut self.retained {
			retained.absorb(pending.retained)?;
		} else {
			self.retained = Some(pending.retained);
		}
		self.pictures
			.push(pending.data.len(), pending.continuation, pending.pts, pending.dts)
			.map_err(assembly_error)?;
		self.tail.extend_from_slice(&pending.data);
		self.account()
	}

	fn account(&mut self) -> Result<()> {
		if let Some(retained) = &mut self.retained {
			let (bytes, units) = self.pictures.charges(self.tail.len(), self.current.len());
			retained.resize(bytes, units)?;
		}
		Ok(())
	}

	/// Return one AU at a time so later parameter sets cannot precede its validation.
	pub fn next(&mut self, eof: bool) -> Result<Option<Unit>> {
		loop {
			if self.tail.is_empty() {
				return if eof { self.emit(false) } else { Ok(None) };
			}
			let found = if self.pictures.acquiring() {
				let found = engine::find_start_code(&self.tail);
				work(found.unwrap_or(self.tail.len()));
				found
			} else {
				None
			};
			let start = match self.pictures.header(&self.tail, found, eof).map_err(assembly_error)? {
				Header::Wait => return Ok(None),
				Header::Discard(len) => {
					self.tail.advance(len);
					self.account()?;
					continue;
				}
				Header::Read(start) => start,
			};
			let (first, slice) = self.codec.boundary(staged(&self.tail, start..)?)?;
			let from = match self.pictures.begin(start, first, slice).map_err(assembly_error)? {
				Boundary::Emit => return self.emit(false),
				Boundary::Orphan => {
					self.current.clear();
					self.tail.advance(start);
					self.account()?;
					continue;
				}
				Boundary::Scan(from) => from,
			};
			self.account()?;
			let rest = staged(&self.tail, from..)?;
			let found = engine::find_start_code(rest);
			work(found.unwrap_or(rest.len()));
			let Some(end) = self.pictures.end(from, rest, found, eof) else {
				self.account()?;
				return Ok(None);
			};

			// Validate again on exactly this NAL. A following prefix can
			// otherwise supply header bytes missing from a truncated NAL.
			let nal = staged(&self.tail, start..end)?;
			let (_, slice) = self.codec.boundary(nal)?;
			let action = self.pictures.consume(nal, slice, end).map_err(assembly_error)?;
			match action {
				NalAction::Skip => {}
				NalAction::Append | NalAction::Emit(_) => {
					self.current.extend_from_slice(&START_CODE);
					self.current.extend_from_slice(nal);
				}
				NalAction::Clear(sequence) => {
					self.current.clear();
					if sequence {
						self.clock.reset();
					}
				}
			}
			self.tail.advance(end);
			self.account()?;
			if let NalAction::Emit(sequence) = action {
				return self.emit(sequence);
			}
		}
	}

	fn emit(&mut self, end_sequence: bool) -> Result<Option<Unit>> {
		let Some(stamp) = self.pictures.take().map_err(assembly_error)? else {
			return Ok(None);
		};
		let data = std::mem::take(&mut self.current).freeze();
		let retained = self
			.retained
			.as_mut()
			.ok_or_else(|| malformed!("missing picture reservation"))?
			.take(data.len(), 1);
		Ok(Some(Unit {
			data,
			pts: stamp.pts.map(Timestamp::Ticks),
			reorder: stamp.reorder,
			end_sequence,
			_retained: retained,
		}))
	}

	/// Release everything buffered at end of input.
	pub fn finish(&mut self) {
		*self = Self::new(self.codec);
	}

	/// Discard incomplete pictures and restart timing after a discontinuity.
	pub fn reset(&mut self) {
		self.clock.reset();
		self.tail = BytesMut::new();
		self.pictures = Pictures::new(matches!(self.codec, Codec::Hevc));
		self.current = BytesMut::new();
		self.retained = None;
	}
}

/// One proportional AVC clock must be declared explicitly by the TS descriptor;
/// an SPS fixed frame rate alone says nothing about numeric POC distance.
pub fn temporal_poc(descriptors: &[crate::descriptor::Descriptor]) -> Result<bool> {
	let mut proportional = false;
	for descriptor in descriptors.iter().filter(|d| d.tag == 0x2a) {
		proportional |= engine::temporal_poc(&descriptor.data).map_err(|error| match error {
			DescriptorError::Truncated => malformed!("truncated AVC timing descriptor"),
			DescriptorError::Length => malformed!("invalid AVC timing descriptor length"),
		})?;
	}
	Ok(proportional)
}

#[cfg(test)]
mod test;
