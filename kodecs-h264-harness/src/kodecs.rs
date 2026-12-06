//! kodecs-h264's own decoder behind [`Decoder`].

use kodecs_h264::split_annex_b;

use crate::{Decoder, Error, Picture, Plane, Result};

/// kodecs-h264's decoder.
#[derive(Default)]
pub struct Kodecs {
	decoder: kodecs_h264::Decoder,
	/// The size of the pieces [`Decoder::send`] feeds each access unit in, if not whole units.
	packet: Option<usize>,
	/// The zero bytes [`send_part`](Self::send_part) has held back, which may open a start code
	/// or trail a unit.
	zeros: usize,
	/// Whether a NAL unit is open.
	open: bool,
	/// The bytes of the open unit a call takes.
	piece: Vec<u8>,
}

impl Kodecs {
	/// A decoder that has seen no parameter sets.
	pub fn new() -> Self {
		Self::default()
	}

	/// A decoder fed each access unit in `size`-byte pieces through
	/// [`send_part`](Self::send_part), as packets off a network arrive.
	pub fn packets(size: usize) -> Self {
		Self {
			packet: Some(size.max(1)),
			..Self::default()
		}
	}

	/// Takes the next bytes of an Annex B access unit, decoding every macroblock they complete;
	/// `end` marks its last bytes. A NAL unit may span calls. Returns the first error of the
	/// call's units, after the rest of its bytes decode.
	pub fn send_part(&mut self, bytes: &[u8], id: u64, end: bool) -> Result<()> {
		let mut first = Ok(());
		let mut keep = |result: std::result::Result<(), kodecs_h264::Error>| {
			if first.is_ok() {
				first = result.map_err(fail);
			}
		};
		for &byte in bytes {
			match byte {
				0 => self.zeros += 1,
				// A start code ends the open unit, less the zeros before it, and opens the next.
				1 if self.zeros >= 2 => {
					if self.open {
						keep(self.decoder.push(&self.piece, id));
						keep(self.decoder.end_nal());
					}
					self.piece.clear();
					self.zeros = 0;
					self.open = true;
				}
				_ if self.open => {
					self.piece.resize(self.piece.len() + self.zeros, 0);
					self.piece.push(byte);
					self.zeros = 0;
				}
				// Bytes before the first start code belong to no unit.
				_ => self.zeros = 0,
			}
		}
		if self.open {
			keep(self.decoder.push(&self.piece, id));
			self.piece.clear();
			if end {
				keep(self.decoder.end_nal());
			}
		}
		if end {
			self.zeros = 0;
			self.open = false;
		}
		first
	}
}

fn fail(err: kodecs_h264::Error) -> Error {
	Error::Decoder(Box::new(err))
}

impl Decoder for Kodecs {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		if let Some(size) = self.packet {
			let mut first = Ok(());
			let count = au.len().div_ceil(size).max(1);
			for (index, piece) in au.chunks(size).chain(au.is_empty().then_some(&[][..])).enumerate() {
				let result = self.send_part(piece, id, index + 1 == count);
				if first.is_ok() {
					first = result;
				}
			}
			return first;
		}
		let mut rest = au;
		// The first error, after the rest of the access unit decodes: a slice that reports the
		// picture before it lost still starts its own.
		let mut first = Ok(());
		// No unit outgrows its access unit, so this budget refuses none.
		while let Some(nal) = split_annex_b(&mut rest, au.len()).map_err(fail)? {
			if !nal.is_empty() {
				let result = self.decoder.decode(nal, id).map_err(fail);
				if first.is_ok() {
					first = result;
				}
			}
		}
		first
	}

	fn flush(&mut self) -> Result<()> {
		self.decoder.flush().map_err(fail)
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		let Some(picture) = self.decoder.next_picture() else {
			return Ok(None);
		};
		let plane = |index: usize| {
			let plane = picture.plane(index);
			Plane {
				data: plane.data,
				stride: plane.stride,
			}
		};
		Ok(Some(Picture {
			id: picture.tag(),
			width: picture.width(),
			height: picture.height(),
			planes: [plane(0), plane(1), plane(2)],
		}))
	}
}

#[cfg(test)]
mod tests {
	use kodecs_h264::NaluType;

	use super::*;
	use crate::split::nal_units;
	use crate::{access_units, fixture};

	/// Every picture's I420 samples, in output order.
	fn decode(stream: &[u8]) -> Result<Vec<Vec<u8>>> {
		let mut decoder = Kodecs::new();
		let mut pictures = Vec::new();
		let mut drain = |decoder: &mut Kodecs| -> Result<()> {
			while let Some(picture) = decoder.receive()? {
				let mut i420 = Vec::new();
				picture.write_i420(&mut i420);
				pictures.push(i420);
			}
			Ok(())
		};
		let units = access_units(stream, true)?;
		for (id, au) in units.iter(stream).enumerate() {
			decoder.send(au, id as u64)?;
			drain(&mut decoder)?;
		}
		decoder.flush()?;
		drain(&mut decoder)?;
		Ok(pictures)
	}

	/// The extension units the decoder skips still pass the checks every unit does: a set
	/// `forbidden_zero_bit` is a range error, and a unit over the decoder's own bound a budget
	/// error. The base layer's level doesn't bound them, as an enhancement layer may have a higher
	/// one.
	#[test]
	fn checks_extension_units() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let mut decoder = kodecs_h264::Decoder::new();
		let mut parser = kodecs_h264::Parser::new(stream.len());
		for (_, nal) in nal_units(&stream).take(2) {
			if let kodecs_h264::Unit::Sps(sps) = parser.parse(nal).unwrap() {
				assert!(sps.limits.max_nal_bytes < 1 << 20, "{:?}", sps.level);
			}
			decoder.decode(nal, 0).unwrap();
		}
		// Above the base layer's level, and above MAX_NAL_BYTES.
		let mut large = vec![0x55; 1 << 20];
		let mut oversized = vec![0x55; 800_000 * 1200 / 8 + 1];
		// Types 14, 15, 16, 20, and 21.
		for header in [0x6e, 0x6f, 0x70, 0x74, 0x75] {
			assert_eq!(
				decoder.decode(&[header, 0xc0, 0x80, 0x07, 0x80], 0),
				Ok(()),
				"{header:#x}"
			);
			assert_eq!(
				decoder.decode(&[header | 0x80, 0xc0, 0x80, 0x07, 0x80], 0),
				Err(kodecs_h264::Error::Range),
				"{header:#x}"
			);
			large[0] = header;
			assert_eq!(decoder.decode(&large, 0), Ok(()), "{header:#x}");
			oversized[0] = header;
			assert_eq!(
				decoder.decode(&oversized, 0),
				Err(kodecs_h264::Error::Budget),
				"{header:#x}"
			);
		}
		// The base layer still decodes after them.
		for (_, nal) in nal_units(&stream).skip(2) {
			decoder.decode(nal, 0).unwrap();
		}
		decoder.flush().unwrap();
		assert!(decoder.next_picture().is_some());
	}

	/// An Extended profile SPS whose constraint flags keep it to Constrained Baseline decodes,
	/// and one without them is refused.
	#[test]
	fn extended_profile() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let want = decode(&stream).unwrap();
		let extended = |flags: u8| {
			let mut out = Vec::new();
			for (_, nal) in nal_units(&stream) {
				out.extend_from_slice(&[0, 0, 0, 1]);
				out.extend_from_slice(nal);
				if NaluType::new(nal[0] & 0x1f) == NaluType::Sps {
					let at = out.len() - nal.len();
					assert_eq!(out[at + 2] & 0xc0, 0xc0, "the fixture is Constrained Baseline");
					out[at + 1] = 88;
					out[at + 2] = out[at + 2] & !0xc0 | flags;
				}
			}
			out
		};
		assert_eq!(decode(&extended(0xc0)).unwrap(), want);
		for flags in [0x00, 0x80, 0x40] {
			match decode(&extended(flags)) {
				Err(Error::Decoder(err)) => {
					assert_eq!(
						err.downcast_ref::<kodecs_h264::Error>(),
						Some(&kodecs_h264::Error::Unsupported),
						"{flags:#x}"
					);
				}
				other => panic!("{flags:#x}: {other:?}"),
			}
		}
	}
}
