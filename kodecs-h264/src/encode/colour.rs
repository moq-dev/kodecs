//! Typed H.264 colour and range signalling for encoders.

use crate::{Colour, Error, VideoSignal};

macro_rules! table_enum {
	($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $code:literal),+ $(,)? }) => {
		$(#[$meta])*
		#[derive(Debug, Clone, Copy, PartialEq, Eq)]
		#[non_exhaustive]
		#[expect(missing_docs, reason = "variants correspond to H.264 table codes")]
		#[repr(u8)]
		pub enum $name { $($(#[$variant_meta])* $variant = $code),+ }

		impl TryFrom<u8> for $name {
			type Error = Error;
			fn try_from(value: u8) -> Result<Self, Self::Error> {
				match value { $( $code => Ok(Self::$variant), )+ _ => Err(Error::Range) }
			}
		}
	};
}

table_enum! {
	/// `colour_primaries` codes from H.264 Table E-3.
	ColourPrimaries {
		Bt709 = 1, Unspecified = 2, Bt470M = 4, Bt470Bg = 5, Smpte170M = 6,
		Smpte240M = 7, Film = 8, Bt2020 = 9, Smpte428 = 10, Smpte431 = 11,
		Smpte432 = 12, Ebu3213 = 22,
	}
}

table_enum! {
	/// `transfer_characteristics` codes from H.264 Table E-4.
	TransferCharacteristics {
		Bt709 = 1, Unspecified = 2, Gamma22 = 4, Gamma28 = 5, Smpte170M = 6,
		Smpte240M = 7, Linear = 8, Logarithmic = 9, LogarithmicSqrt10 = 10,
		Iec61966_2_4 = 11, Bt1361 = 12, Srgb = 13, Bt2020_10 = 14, Bt2020_12 = 15,
		Smpte2084 = 16, Smpte428 = 17, AribStdB67 = 18,
	}
}

table_enum! {
	/// `matrix_coefficients` codes from H.264 Table E-5. Identity/GBR (0) is excluded.
	MatrixCoefficients {
		Bt709 = 1, Unspecified = 2, Fcc = 4, Bt470Bg = 5, Smpte170M = 6,
		Smpte240M = 7, Ycgco = 8, Bt2020Ncl = 9, Bt2020Cl = 10,
		Smpte2085 = 11, ChromaDerivedNcl = 12, ChromaDerivedCl = 13, Ictcp = 14,
	}
}

/// A validated H.264 colour-description triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ColourDescription {
	/// H.264 Table E-3 colour primaries.
	pub primaries: ColourPrimaries,
	/// H.264 Table E-4 transfer characteristics.
	pub transfer: TransferCharacteristics,
	/// H.264 Table E-5 matrix coefficients.
	pub matrix: MatrixCoefficients,
}

impl TryFrom<Colour> for ColourDescription {
	type Error = Error;
	fn try_from(value: Colour) -> Result<Self, Self::Error> {
		Ok(Self {
			primaries: value.primaries.try_into()?,
			transfer: value.transfer.try_into()?,
			matrix: value.matrix.try_into()?,
		})
	}
}

/// Input range and optional colour description signalled by an encoder SPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Signal {
	/// Whether input samples use the full range.
	pub full_range: bool,
	/// Colour description, when present.
	pub colour: Option<ColourDescription>,
}

impl Signal {
	/// Limited-range BT.709 signalling.
	pub const LIMITED_BT709: Self = Self {
		full_range: false,
		colour: Some(ColourDescription {
			primaries: ColourPrimaries::Bt709,
			transfer: TransferCharacteristics::Bt709,
			matrix: MatrixCoefficients::Bt709,
		}),
	};
	/// Limited-range BT.601 signalling.
	pub const LIMITED_BT601: Self = Self {
		full_range: false,
		colour: Some(ColourDescription {
			primaries: ColourPrimaries::Smpte170M,
			transfer: TransferCharacteristics::Smpte170M,
			matrix: MatrixCoefficients::Smpte170M,
		}),
	};
	/// Full-range signalling without a colour description.
	pub const FULL_RANGE: Self = Self {
		full_range: true,
		colour: None,
	};
}

impl From<Signal> for VideoSignal {
	fn from(value: Signal) -> Self {
		Self {
			video_format: 5,
			full_range: value.full_range,
			colour: value.colour.map(|colour| Colour {
				primaries: colour.primaries as u8,
				transfer: colour.transfer as u8,
				matrix: colour.matrix as u8,
			}),
		}
	}
}
