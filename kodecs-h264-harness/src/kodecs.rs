//! kodecs-h264's own decoder behind [`Decoder`].

use kodecs_h264::split_annex_b;

use crate::{Decoder, Error, Picture, Plane, Result};

/// kodecs-h264's decoder.
#[derive(Default)]
pub struct Kodecs {
	decoder: kodecs_h264::Decoder,
}

impl Kodecs {
	/// A decoder that has seen no parameter sets.
	pub fn new() -> Self {
		Self::default()
	}
}

fn fail(err: kodecs_h264::Error) -> Error {
	Error::Decoder(Box::new(err))
}

impl Decoder for Kodecs {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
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
	use crate::access_units;
	use crate::split::nal_units;

	fn fixture(name: &str) -> Vec<u8> {
		std::fs::read(format!(
			"{}/../kodecs-h264/tests/data/{name}",
			env!("CARGO_MANIFEST_DIR")
		))
		.unwrap()
	}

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

	/// The stream's NAL units, each passed to `edit` with its type, rejoined with start codes.
	fn rewrite(stream: &[u8], mut edit: impl FnMut(NaluType, &[u8], &mut Vec<u8>)) -> Vec<u8> {
		let mut out = Vec::new();
		for (_, nal) in nal_units(stream) {
			edit(NaluType::new(nal[0] & 0x1f), nal, &mut out);
		}
		out
	}

	/// The base layer of an SVC or MVC stream decodes as the AVC stream alone: the decoder skips
	/// prefix units, subset SPSes, and extension slices (7.4.1.2.2).
	#[test]
	fn skips_extension_units() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let want = decode(&stream).unwrap();
		assert!(!want.is_empty());
		let layered = rewrite(&stream, |kind, nal, out| {
			let slice = matches!(kind, NaluType::Slice | NaluType::SliceIdr);
			if slice {
				// A prefix unit: its header, the SVC extension, and a stop bit.
				out.extend_from_slice(&[0, 0, 0, 1, 0x6e, 0xc0, 0x80, 0x07, 0x80]);
			}
			out.extend_from_slice(&[0, 0, 0, 1]);
			out.extend_from_slice(nal);
			match kind {
				// A subset SPS's header and a byte.
				NaluType::Sps => out.extend_from_slice(&[0, 0, 0, 1, 0x6f, 0x80]),
				// An MVC extension slice's header, its extension, and a byte.
				_ if slice => out.extend_from_slice(&[0, 0, 0, 1, 0x74, 0xc0, 0x80, 0x07, 0x80]),
				_ => {}
			}
		});
		assert_eq!(decode(&layered).unwrap(), want);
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
			rewrite(&stream, |kind, nal, out| {
				out.extend_from_slice(&[0, 0, 0, 1]);
				out.extend_from_slice(nal);
				if kind == NaluType::Sps {
					let at = out.len() - nal.len();
					assert_eq!(out[at + 2] & 0xc0, 0xc0, "the fixture is Constrained Baseline");
					out[at + 1] = 88;
					out[at + 2] = out[at + 2] & !0xc0 | flags;
				}
			})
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
