#![forbid(unsafe_code)]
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

	/// The `colour_primaries`, `transfer_characteristics`, and `matrix_coefficients` code points.
	pub(crate) const fn code_points(self) -> (u8, u8, u8) {
		let primaries = match self.primaries {
			Primaries::Smpte170m => 6,
			Primaries::Bt470bg => 5,
			Primaries::Bt709 => 1,
			Primaries::Bt2020 => 9,
			Primaries::Unspecified => 2,
		};
		let transfer = match self.transfer {
			Transfer::Bt709 => 1,
			Transfer::Pq => 16,
			Transfer::Hlg => 18,
			Transfer::Unspecified => 2,
		};
		let matrix = match self.matrix {
			Matrix::Bt601 => 6,
			Matrix::Bt709 => 1,
			Matrix::Bt2020 => 9,
		};
		(primaries, transfer, matrix)
	}

	/// The Y, Cb, and Cr rows of the RGB conversion: each output sample is `[r, g, b, offset]`
	/// dotted with `(R, G, B, 1)`, all on the 0..=255 scale.
	#[cfg(any(unix, test))]
	pub(crate) const fn coefficients(self) -> [[f32; 4]; 3] {
		let (kr, kb) = match self.matrix {
			Matrix::Bt601 => (0.299, 0.114),
			Matrix::Bt709 => (0.2126, 0.0722),
			Matrix::Bt2020 => (0.2627, 0.0593),
		};
		let kg = 1.0 - kr - kb;
		let (luma, chroma, offset) = if self.full_range {
			(1.0, 1.0, 0.0)
		} else {
			(219.0 / 255.0, 224.0 / 255.0, 16.0)
		};
		// Cb = (B - Y') / (2 (1 - Kb)) and Cr = (R - Y') / (2 (1 - Kr)), with Y' substituted.
		let cb = chroma / (2.0 * (1.0 - kb));
		let cr = chroma / (2.0 * (1.0 - kr));
		[
			[luma * kr, luma * kg, luma * kb, offset],
			[-cb * kr, -cb * kg, cb * (1.0 - kb), 128.0],
			[cr * (1.0 - kr), -cr * kg, -cr * kb, 128.0],
		]
	}
}
