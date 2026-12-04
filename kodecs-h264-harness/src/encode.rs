//! Encoding raw frames, and checking that every decoder decodes the result to the encoder's own
//! reconstruction, bit for bit.

use std::ops::Range;

use crate::{Decoder, Error, Picture, Result, source::Frame};

/// An H.264 encoder fed one frame at a time.
///
/// The calls follow the same send and receive model as [`Decoder`]: after each
/// [`send`](Self::send), [`receive`](Self::receive) until it returns `None`; after
/// [`flush`](Self::flush), receive what the encoder still held. An encoder may hand out an access
/// unit in several chunks, as its bytes become final, so a caller sees its first byte early.
pub trait Encoder {
	/// Encodes one frame, tagging its access unit with the frame's `id`.
	fn send(&mut self, frame: &Picture<'_>) -> Result<()>;

	/// Ends the stream, so the encoder releases every access unit it holds.
	fn flush(&mut self) -> Result<()>;

	/// The next chunk of Annex B bytes, in decoding order, if one is ready.
	fn receive(&mut self) -> Result<Option<Chunk<'_>>>;
}

/// The live stream every encoder the benchmarks compare is configured for, at matched
/// settings: one IDR picture, then P pictures only, with no B-frames, no lookahead, and a rate
/// buffer one frame long, where the encoder has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
	/// Luma width in pixels.
	pub width: usize,
	/// Luma height in pixels.
	pub height: usize,
	/// Frames per second, as a numerator and denominator.
	pub fps: (u32, u32),
	/// Target bitrate in bits per second.
	pub bitrate: u32,
	/// Threads the encoder may use.
	pub threads: usize,
}

/// Part or all of an access unit, borrowed from the encoder that output it.
#[derive(Debug)]
pub struct Chunk<'a> {
	/// The `id` of the frame this access unit codes.
	pub id: u64,
	/// The bytes, which continue the access unit's earlier chunks.
	pub data: &'a [u8],
	/// Whether this chunk ends the access unit.
	pub last: bool,
	/// With the last chunk, the picture a decoder must output for this access unit, if the
	/// encoder exposes its reconstruction.
	pub reconstruction: Option<Picture<'a>>,
}

/// A stream an [`Encoder`] output.
#[derive(Debug, Clone, Default)]
pub struct Encoded {
	/// Every access unit's bytes, in decoding order.
	pub stream: Vec<u8>,
	/// Each access unit's range of [`stream`](Self::stream), in decoding order, the `n`th coding
	/// frame `n`.
	pub units: Vec<Range<usize>>,
	/// Every frame's reconstruction, by id, if the encoder exposed it for every access unit.
	pub reconstruction: Option<Vec<Frame>>,
}

impl Encoded {
	/// Access unit `index`'s bytes.
	pub fn unit(&self, index: usize) -> &[u8] {
		&self.stream[self.units[index].clone()]
	}
}

/// Encodes `frames`, tagged `0..`, in order, and collects the stream.
///
/// Fails when the encoder outputs access units out of order, starts one before ending the last,
/// or outputs a different number of them than it took frames, since an encoder without B-frames,
/// as a live one is, codes each frame in its own access unit as it arrives.
pub fn encode(encoder: &mut dyn Encoder, frames: &[Frame]) -> Result<Encoded> {
	let mut encoded = Encoded {
		reconstruction: Some(Vec::with_capacity(frames.len())),
		..Default::default()
	};
	let mut start = None;
	let mut drain = |encoder: &mut dyn Encoder, encoded: &mut Encoded| -> Result<()> {
		while let Some(chunk) = encoder.receive()? {
			let index = encoded.units.len();
			if chunk.id != index as u64 {
				return Err(order(format!(
					"a chunk of frame {} where frame {index} was next",
					chunk.id
				)));
			}
			let at = *start.get_or_insert(encoded.stream.len());
			encoded.stream.extend_from_slice(chunk.data);
			if !chunk.last {
				continue;
			}
			encoded.units.push(at..encoded.stream.len());
			start = None;
			match (chunk.reconstruction, &mut encoded.reconstruction) {
				(Some(picture), Some(frames)) => frames.push(Frame::copy(&picture)),
				(None, reconstruction) => *reconstruction = None,
				(Some(_), None) => {}
			}
		}
		Ok(())
	};
	for (id, frame) in frames.iter().enumerate() {
		encoder.send(&frame.picture(id as u64))?;
		drain(encoder, &mut encoded)?;
	}
	encoder.flush()?;
	drain(encoder, &mut encoded)?;
	if start.is_some() {
		return Err(order("an access unit without its last chunk".into()));
	}
	if encoded.units.len() != frames.len() {
		return Err(Error::Count {
			decoded: encoded.units.len(),
			expected: frames.len(),
		});
	}
	Ok(encoded)
}

fn order(detail: String) -> Error {
	Error::Unsupported(format!("encoder output {detail}"))
}

/// Decodes `encoded` with `decoder`, an access unit at a time, and returns every picture, failing
/// unless each comes out in order, one for each access unit.
pub fn decode(encoded: &Encoded, decoder: &mut dyn Decoder) -> Result<Vec<Frame>> {
	let mut frames = Vec::with_capacity(encoded.units.len());
	let receive = |decoder: &mut dyn Decoder, frames: &mut Vec<Frame>| -> Result<()> {
		while let Some(picture) = decoder.receive()? {
			if picture.id != frames.len() as u64 {
				return Err(Error::Mismatch {
					picture: frames.len(),
					detail: format!("output access unit {}'s picture in its place", picture.id),
				});
			}
			frames.push(Frame::copy(&picture));
		}
		Ok(())
	};
	for index in 0..encoded.units.len() {
		decoder.send(encoded.unit(index), index as u64)?;
		receive(decoder, &mut frames)?;
	}
	decoder.flush()?;
	receive(decoder, &mut frames)?;
	if frames.len() != encoded.units.len() {
		return Err(Error::Count {
			decoded: frames.len(),
			expected: encoded.units.len(),
		});
	}
	Ok(frames)
}

/// Fails on the first frame of `got` that differs from `want`'s, bit for bit.
pub fn compare(want: &[Frame], got: &[Frame]) -> Result<()> {
	for (index, (want, got)) in want.iter().zip(got).enumerate() {
		if (want.width, want.height) != (got.width, got.height) {
			return Err(Error::Mismatch {
				picture: index,
				detail: format!(
					"{}x{} where {}x{} was expected",
					got.width, got.height, want.width, want.height
				),
			});
		}
		for plane in 0..3 {
			let width = if plane == 0 { want.width } else { want.width.div_ceil(2) };
			if let Some(at) = want.plane(plane).iter().zip(got.plane(plane)).position(|(a, b)| a != b) {
				return Err(Error::Mismatch {
					picture: index,
					detail: format!(
						"plane {plane} first differs at ({}, {}): {} where {} was expected",
						at % width,
						at / width,
						got.plane(plane)[at],
						want.plane(plane)[at]
					),
				});
			}
		}
	}
	if want.len() != got.len() {
		return Err(Error::Count {
			decoded: got.len(),
			expected: want.len(),
		});
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use std::collections::VecDeque;

	use super::*;
	use crate::Plane;

	/// Hands back each frame's bytes as an access unit in two chunks, its reconstruction the frame
	/// itself, after holding `delay` frames, as a frame-threaded encoder does.
	struct Echo {
		delay: usize,
		held: VecDeque<Frame>,
		next: u64,
		out: Option<(u64, Frame, bool)>,
		flushing: bool,
	}

	impl Encoder for Echo {
		fn send(&mut self, frame: &Picture<'_>) -> Result<()> {
			self.held.push_back(Frame::copy(frame));
			Ok(())
		}

		fn flush(&mut self) -> Result<()> {
			self.flushing = true;
			Ok(())
		}

		fn receive(&mut self) -> Result<Option<Chunk<'_>>> {
			if self.out.as_ref().is_some_and(|(_, _, last)| *last) {
				self.out = None;
			}
			if let Some((_, _, last)) = &mut self.out {
				*last = true;
			} else if self.held.len() > self.delay || (self.flushing && !self.held.is_empty()) {
				let frame = self.held.pop_front().unwrap();
				self.out = Some((self.next, frame, false));
				self.next += 1;
			} else {
				return Ok(None);
			}
			let (id, frame, last) = self.out.as_ref().unwrap();
			let half = frame.data.len() / 2;
			let data = if *last {
				&frame.data[half..]
			} else {
				&frame.data[..half]
			};
			Ok(Some(Chunk {
				id: *id,
				data,
				last: *last,
				reconstruction: last.then(|| frame.picture(*id)),
			}))
		}
	}

	fn frames() -> Vec<Frame> {
		(0..5u8)
			.map(|n| Frame {
				width: 2,
				height: 2,
				data: vec![n; 6],
			})
			.collect()
	}

	#[test]
	fn collects_delayed_chunks() {
		let frames = frames();
		let mut echo = Echo {
			delay: 2,
			held: VecDeque::new(),
			next: 0,
			out: None,
			flushing: false,
		};
		let encoded = encode(&mut echo, &frames).unwrap();
		assert_eq!(encoded.units.len(), 5);
		assert_eq!(encoded.unit(3), [3; 6]);
		assert_eq!(encoded.reconstruction.as_deref(), Some(&frames[..]));
	}

	#[test]
	fn compare_finds_a_changed_sample() {
		let want = frames();
		compare(&want, &want).unwrap();
		let mut got = want.clone();
		got[3].data[5] ^= 1;
		let err = compare(&want, &got).unwrap_err();
		assert!(matches!(err, Error::Mismatch { picture: 3, .. }), "{err}");
		got.truncate(2);
		assert!(matches!(
			compare(&want, &got),
			Err(Error::Count {
				decoded: 2,
				expected: 5
			})
		));
	}

	/// Outputs each access unit's first byte as a picture of it, holding `delay` pictures.
	struct Bytes {
		held: VecDeque<(u64, [u8; 6])>,
		delay: usize,
		flushing: bool,
		out: [u8; 6],
	}

	impl Decoder for Bytes {
		fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
			self.held.push_back((id, [au[0]; 6]));
			Ok(())
		}

		fn flush(&mut self) -> Result<()> {
			self.flushing = true;
			Ok(())
		}

		fn receive(&mut self) -> Result<Option<Picture<'_>>> {
			if self.held.len() <= self.delay && !(self.flushing && !self.held.is_empty()) {
				return Ok(None);
			}
			let (id, out) = self.held.pop_front().unwrap();
			self.out = out;
			let (y, uv) = self.out.split_at(4);
			Ok(Some(Picture {
				id,
				width: 2,
				height: 2,
				planes: [
					Plane { data: y, stride: 2 },
					Plane {
						data: &uv[..1],
						stride: 1,
					},
					Plane {
						data: &uv[1..],
						stride: 1,
					},
				],
			}))
		}
	}

	#[test]
	fn decodes_in_order() {
		let frames = frames();
		let encoded = Encoded {
			stream: (0..5).collect(),
			units: (0..5).map(|n| n..n + 1).collect(),
			reconstruction: None,
		};
		let mut decoder = Bytes {
			held: VecDeque::new(),
			delay: 1,
			flushing: false,
			out: [0; 6],
		};
		let decoded = decode(&encoded, &mut decoder).unwrap();
		compare(&frames, &decoded).unwrap();
	}
}
