//! Worker bindings for the site's logo. Each frame goes from RGBA to H.264 and back.
#![forbid(unsafe_code)]

use kodecs_h264::{
	Decoder, Encoder, PlaneRef, Yuv420,
	encode::{Config, Rate},
};
use kodecs_yuv::{Color, I420, Matrix, Packed, Plane, Range, Size, Yuv, from_rgb, to_rgb};
use std::num::NonZeroU32;
use wasm_bindgen::prelude::*;

const COLOR: Color = Color {
	matrix: Matrix::Bt601,
	range: Range::Full,
};

fn error(e: impl std::fmt::Display) -> JsError {
	JsError::new(&format!("{e:#}"))
}

#[wasm_bindgen]
pub struct Loopback {
	size: Size,
	encoder: Encoder,
	decoder: Decoder,
	/// Y, then Cb, then Cr, without padding.
	planes: Vec<u8>,
	unit: Vec<u8>,
	tag: u64,
}

#[wasm_bindgen]
impl Loopback {
	#[wasm_bindgen(constructor)]
	pub fn new(width: u32, height: u32, fps: u32) -> Result<Self, JsError> {
		let mut config = Config::new(width, height, (fps, 1));
		// The first rate sets the stream's level, so leave room for a quantizer of zero.
		config.rate = Rate::Variable {
			bitrate: NonZeroU32::new(40_000_000).unwrap(),
		};
		let size = Size {
			width: width as usize,
			height: height as usize,
		};
		Ok(Self {
			size,
			encoder: Encoder::new(config).map_err(error)?,
			decoder: Decoder::new(),
			planes: vec![0; size.width * size.height * 3 / 2],
			unit: Vec::new(),
			tag: 0,
		})
	}

	/// Converts the next frame.
	pub fn load(&mut self, rgba: &[u8]) -> Result<(), JsError> {
		let Size { width, height } = self.size;
		let (y, chroma) = self.planes.split_at_mut(width * height);
		let (cb, cr) = chroma.split_at_mut(width * height / 4);
		let to = Yuv::I420(I420 {
			y: Plane { data: y, stride: width },
			cb: Plane {
				data: cb,
				stride: width / 2,
			},
			cr: Plane {
				data: cr,
				stride: width / 2,
			},
		});
		let from = Plane {
			data: rgba,
			stride: width * 4,
		};
		from_rgb(self.size, from, Packed::Rgba, to, COLOR).map_err(error)
	}

	/// Encodes the loaded frame and returns its size in bytes.
	pub fn encode(&mut self, quantizer: u8, key: bool) -> Result<usize, JsError> {
		let Size { width, height } = self.size;
		self.encoder.set_rate(Rate::Quantizer(quantizer)).map_err(error)?;
		let (y, chroma) = self.planes.split_at(width * height);
		let (cb, cr) = chroma.split_at(width * height / 4);
		let half = |data| PlaneRef {
			data,
			stride: width / 2,
			width: width / 2,
			height: height / 2,
		};
		let picture = Yuv420 {
			y: PlaneRef {
				data: y,
				stride: width,
				width,
				height,
			},
			cb: half(cb),
			cr: half(cr),
		};
		self.unit.clear();
		self.encoder.encode(picture, key, &mut self.unit).map_err(error)?;
		Ok(self.unit.len())
	}

	/// Decodes what `encode` wrote.
	pub fn decode(&mut self) -> Result<Vec<u8>, JsError> {
		let unit = self.decoder.decode_access_unit(&self.unit, self.tag).map_err(error)?;
		if let Some(lost) = unit.lost {
			return Err(error(lost));
		}
		self.tag += 1;
		let picture = self
			.decoder
			.next_picture()
			.ok_or_else(|| error("the decoder held its picture back"))?;
		let Yuv420 { y, cb, cr } = picture.planes();
		let from = Yuv::I420(I420 {
			y: Plane {
				data: y.data,
				stride: y.stride,
			},
			cb: Plane {
				data: cb.data,
				stride: cb.stride,
			},
			cr: Plane {
				data: cr.data,
				stride: cr.stride,
			},
		});
		let mut rgba = vec![0; self.size.width * self.size.height * 4];
		let to = Plane {
			data: &mut rgba[..],
			stride: self.size.width * 4,
		};
		to_rgb(self.size, from, to, Packed::Rgba, COLOR).map_err(error)?;
		Ok(rgba)
	}
}
