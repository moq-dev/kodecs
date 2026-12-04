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
