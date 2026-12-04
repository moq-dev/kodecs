//! Joins the single-frame packets of a long frame into one packet, from libopus's
//! src/repacketizer.c.
//! Copyright (c) 2011 Xiph.Org Foundation.
//!
//! Only what the encoder uses: no padding, self-delimiting, or extensions.

use crate::safe::Error;
use crate::safe::config::SampleRate;
use crate::safe::packet::{Packet, Toc};

/// Frames collected from packets of one configuration: `OpusRepacketizer`.
pub(super) struct Repacketizer {
	toc: u8,
	/// Samples per frame at 8 kHz.
	frame_samples: usize,
	data: Vec<u8>,
	lens: Vec<usize>,
}

impl Repacketizer {
	pub(super) fn new() -> Self {
		Self {
			toc: 0,
			frame_samples: 0,
			data: Vec::new(),
			lens: Vec::new(),
		}
	}

	/// `opus_repacketizer_cat`: add `packet`'s frames, which must share the earlier packets'
	/// mode, bandwidth, and frame size, up to 120 ms in all.
	pub(super) fn cat(&mut self, packet: &[u8]) -> Result<(), Error> {
		let &first = packet.first().ok_or(Error::InvalidPacket)?;
		if self.lens.is_empty() {
			self.toc = first;
			self.frame_samples = Toc::new(first).samples_per_frame(SampleRate::Hz8000);
		} else if self.toc & 0xfc != first & 0xfc {
			return Err(Error::InvalidPacket);
		}
		let parsed = Packet::parse(packet)?;
		let frames = parsed.frames();
		if frames.len() == 0 || (frames.len() + self.lens.len()) * self.frame_samples > 960 {
			return Err(Error::InvalidPacket);
		}
		for frame in frames {
			self.data.extend_from_slice(frame);
			self.lens.push(frame.len());
		}
		Ok(())
	}

	/// `opus_repacketizer_out`: write every frame as one packet into `out`, returning its length.
	pub(super) fn out(&self, out: &mut [u8]) -> Result<usize, Error> {
		let len = &self.lens[..];
		let count = len.len();
		let toc = self.toc & 0xfc;
		let ptr;
		let tot_size;
		match count {
			0 => return Err(Error::BadArg),
			1 => {
				tot_size = len[0] + 1;
				check(tot_size, out)?;
				out[0] = toc;
				ptr = 1;
			}
			2 if len[0] == len[1] => {
				tot_size = 2 * len[0] + 1;
				check(tot_size, out)?;
				out[0] = toc | 1;
				ptr = 1;
			}
			2 => {
				tot_size = len[0] + len[1] + 2 + usize::from(len[0] >= 252);
				check(tot_size, out)?;
				out[0] = toc | 2;
				ptr = 1 + encode_size(len[0], &mut out[1..]);
			}
			_ => {
				let vbr = len.iter().any(|&l| l != len[0]);
				if vbr {
					tot_size = 2
						+ len[..count - 1]
							.iter()
							.map(|&l| 1 + usize::from(l >= 252) + l)
							.sum::<usize>() + len[count - 1];
					check(tot_size, out)?;
					out[0] = toc | 3;
					out[1] = count as u8 | 0x80;
					let mut end = 2;
					for &l in &len[..count - 1] {
						end += encode_size(l, &mut out[end..]);
					}
					ptr = end;
				} else {
					tot_size = count * len[0] + 2;
					check(tot_size, out)?;
					out[0] = toc | 3;
					out[1] = count as u8;
					ptr = 2;
				}
			}
		}
		out[ptr..ptr + self.data.len()].copy_from_slice(&self.data);
		Ok(tot_size)
	}
}

fn check(size: usize, out: &[u8]) -> Result<(), Error> {
	if size > out.len() {
		Err(Error::BufferTooSmall)
	} else {
		Ok(())
	}
}

/// Write a frame length in one or two bytes, returning how many.
fn encode_size(size: usize, out: &mut [u8]) -> usize {
	if size < 252 {
		out[0] = size as u8;
		1
	} else {
		out[0] = 252 + (size & 3) as u8;
		out[1] = ((size - usize::from(out[0])) >> 2) as u8;
		2
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Join `lens`-sized frames of TOC 0x80 (CELT NB 2.5 ms), checking the frames round trip.
	fn round_trip(lens: &[usize]) -> Vec<u8> {
		let mut rp = Repacketizer::new();
		for (i, &len) in lens.iter().enumerate() {
			let mut packet = vec![0x80];
			packet.extend((0..len).map(|j| (i * 7 + j) as u8));
			rp.cat(&packet).unwrap();
		}
		let mut out = vec![0; 4000];
		let len = rp.out(&mut out).unwrap();
		out.truncate(len);
		let parsed = Packet::parse(&out).unwrap();
		let frames: Vec<&[u8]> = parsed.frames().collect();
		assert_eq!(frames.len(), lens.len());
		for (i, (frame, &len)) in frames.iter().zip(lens).enumerate() {
			assert!(frame.iter().copied().eq((0..len).map(|j| (i * 7 + j) as u8)));
		}
		out
	}

	#[test]
	fn picks_each_framing_code() {
		assert_eq!(round_trip(&[5])[0] & 3, 0);
		assert_eq!(round_trip(&[5, 5])[0] & 3, 1);
		assert_eq!(round_trip(&[5, 300])[0] & 3, 2);
		let cbr = round_trip(&[4, 4, 4]);
		assert_eq!((cbr[0] & 3, cbr[1]), (3, 3));
		let vbr = round_trip(&[0, 260, 3, 1]);
		assert_eq!((vbr[0] & 3, vbr[1]), (3, 0x84));
	}

	#[test]
	fn rejects_mismatched_and_overlong_input() {
		let mut rp = Repacketizer::new();
		rp.cat(&[0x80, 1]).unwrap();
		assert_eq!(rp.cat(&[0x88, 1]), Err(Error::InvalidPacket));
		// 2.5 ms frames: 48 make 120 ms.
		for _ in 1..48 {
			rp.cat(&[0x80, 1]).unwrap();
		}
		assert_eq!(rp.cat(&[0x80, 1]), Err(Error::InvalidPacket));
		let mut small = [0; 10];
		assert_eq!(rp.out(&mut small), Err(Error::BufferTooSmall));
	}
}
