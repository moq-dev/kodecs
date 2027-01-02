#![forbid(unsafe_code)]

use crate::api;
/// The matrix between RGB and Y'CbCr.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Matrix {
	/// BT.601.
	Bt601,
	/// BT.709.
	Bt709,
	/// BT.2020 non-constant luminance.
	Bt2020,
}
/// CICP colour primaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Primaries {
	/// SMPTE 170M / BT.601 NTSC.
	Smpte170m,
	/// BT.470 BG / BT.601 PAL.
	Bt470bg,
	/// BT.709.
	Bt709,
	/// BT.2020.
	Bt2020,
	/// Unspecified.
	Unspecified,
}
/// CICP transfer characteristic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Transfer {
	/// BT.709, whose curve BT.601 and BT.2020 share.
	Bt709,
	/// SMPTE ST 2084 perceptual quantizer.
	Pq,
	/// ARIB STD-B67 hybrid log-gamma.
	Hlg,
	/// Unspecified.
	Unspecified,
}
/// The colour space of the encoded samples, written to the stream's VUI and used to convert
/// external RGB images.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
	/// Matrix.
	pub matrix: Matrix,
	/// Full sample range rather than limited.
	pub full_range: bool,
	/// Primaries.
	pub primaries: Primaries,
	/// Transfer.
	pub transfer: Transfer,
}
impl Default for Color {
	fn default() -> Self {
		Self::BT709
	}
}
impl Color {
	/// Limited-range BT.601 with SMPTE 170M primaries.
	pub const BT601: Self = Self {
		matrix: Matrix::Bt601,
		full_range: false,
		primaries: Primaries::Smpte170m,
		transfer: Transfer::Bt709,
	};
	/// Limited-range BT.709.
	pub const BT709: Self = Self {
		matrix: Matrix::Bt709,
		full_range: false,
		primaries: Primaries::Bt709,
		transfer: Transfer::Bt709,
	};

	/// Converts to the Rattle core's colour representation.
	pub(crate) fn to_core(self) -> api::Color {
		api::Color {
			matrix: match self.matrix {
				Matrix::Bt601 => api::Matrix::Bt601,
				Matrix::Bt709 => api::Matrix::Bt709,
				Matrix::Bt2020 => api::Matrix::Bt2020,
			},
			full_range: self.full_range,
			primaries: match self.primaries {
				Primaries::Smpte170m => api::Primaries::Smpte170m,
				Primaries::Bt470bg => api::Primaries::Bt470bg,
				Primaries::Bt709 => api::Primaries::Bt709,
				Primaries::Bt2020 => api::Primaries::Bt2020,
				Primaries::Unspecified => api::Primaries::Unspecified,
			},
			transfer: match self.transfer {
				Transfer::Bt709 => api::Transfer::Bt709,
				Transfer::Pq => api::Transfer::Pq,
				Transfer::Hlg => api::Transfer::Hlg,
				Transfer::Unspecified => api::Transfer::Unspecified,
			},
		}
	}

	/// The `colour_primaries`, `transfer_characteristics`, and `matrix_coefficients` code points.
	#[cfg(test)]
	pub(crate) fn code_points(self) -> (u8, u8, u8) {
		api::code_points(self.to_core())
	}

	/// The Y, Cb, and Cr rows of the RGB conversion: each output sample is `[r, g, b, offset]`
	/// dotted with `(R, G, B, 1)`, all on the 0..=255 scale.
	#[cfg(any(unix, test))]
	pub(crate) fn coefficients(self) -> [[f32; 4]; 3] {
		api::coefficients(self.to_core().matrix, self.full_range)
	}
}
