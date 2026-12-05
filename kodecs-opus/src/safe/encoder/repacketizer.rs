//! Joins the single-frame packets of a long frame into one packet, from libopus's
//! src/repacketizer.c.
//! Copyright (c) 2011 Xiph.Org Foundation.
//!
//! Only what the encoder uses: up to six frames, as 120 ms codes in 20 ms frames, without
//! padding, self-delimiting, or extensions.

use crate::safe::Error;
use crate::safe::config::SampleRate;
use crate::safe::packet::{Packet, Toc};

/// The most frames the encoder joins.
const MAX_FRAMES: usize = 6;
/// The most bytes a frame codes.
const MAX_FRAME_BYTES: usize = 1275;

/// Frames collected from packets of one configuration: `OpusRepacketizer`.
pub(super) struct Repacketizer {
	toc: u8,
	/// Samples per frame at 8 kHz.
	frame_samples: usize,
	/// The frames, back to back.
	data: [u8; MAX_FRAMES * MAX_FRAME_BYTES],
	len: [usize; MAX_FRAMES],
	count: usize,
}

impl Repacketizer {
	pub(super) fn new() -> Self {
		Self {
			toc: 0,
			frame_samples: 0,
			data: [0; MAX_FRAMES * MAX_FRAME_BYTES],
			len: [0; MAX_FRAMES],
			count: 0,
		}
	}

	/// `opus_repacketizer_cat`: add `packet`'s frames, which must share the earlier packets'
	/// mode, bandwidth, and frame size, up to 120 ms and six frames in all.
	pub(super) fn cat(&mut self, packet: &[u8]) -> Result<(), Error> {
		let &first = packet.first().ok_or(Error::InvalidPacket)?;
		if self.count == 0 {
			self.toc = first;
			self.frame_samples = Toc::new(first).samples_per_frame(SampleRate::Hz8000);
		} else if self.toc & 0xfc != first & 0xfc {
			return Err(Error::InvalidPacket);
		}
		let parsed = Packet::parse(packet)?;
		let frames = parsed.frames();
		let count = self.count + frames.len();
		if frames.len() == 0 || count * self.frame_samples > 960 {
			return Err(Error::InvalidPacket);
		}
		if count > MAX_FRAMES {
			return Err(Error::Unimplemented);
		}
		let mut end = self.len[..self.count].iter().sum::<usize>();
		for frame in frames {
			self.data[end..end + frame.len()].copy_from_slice(frame);
			end += frame.len();
			self.len[self.count] = frame.len();
			self.count += 1;
		}
		Ok(())
	}

	/// `opus_repacketizer_out`: write every frame as one packet into `out`, returning its length.
	pub(super) fn out(&self, out: &mut [u8]) -> Result<usize, Error> {
		let len = &self.len[..self.count];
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
		let data = &self.data[..len.iter().sum::<usize>()];
		out[ptr..ptr + data.len()].copy_from_slice(data);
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
