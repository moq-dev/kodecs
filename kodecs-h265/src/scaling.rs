use crate::bits::BitReader;

use crate::Result;
use crate::bits::ensure;

/// Table 7-5: the default 4x4 list.
const DEFAULT_4X4: [u8; 16] = [16; 16];

/// Table 7-6: the default intra list for 8x8 and larger, in up-right diagonal scan.
const DEFAULT_INTRA: [u8; 64] = [
	16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20, 21, 20, 19, 21, 24,
	22, 22, 24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31, 29, 36, 41, 44, 41, 36, 47, 54, 54, 47,
	65, 70, 65, 88, 88, 115,
];

/// Table 7-6: the default inter list for 8x8 and larger, in up-right diagonal scan.
const DEFAULT_INTER: [u8; 64] = [
	16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20, 20, 20, 20, 20, 24,
	24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28, 28, 33, 33, 33, 33, 33, 41, 41, 41, 41,
	54, 54, 54, 71, 71, 91,
];

/// `ScalingList` (7.4.5): the scaling lists of each size and matrix, in up-right diagonal scan.
///
/// The 32x32 size codes only matrices 0 and 3; the others, which only 4:4:4 uses, hold the
/// 16x16 lists and DC coefficients of the same matrix (7.3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScalingLists {
	/// `scaling_list_dc_coef_minus8[0][matrixId]`: the 16x16 DC coefficient, less 8.
	pub scaling_list_dc_coef_minus8_16x16: [i16; 6],
	/// `scaling_list_dc_coef_minus8[1][matrixId]`: the 32x32 DC coefficient, less 8.
	pub scaling_list_dc_coef_minus8_32x32: [i16; 6],
	/// The 4x4 lists.
	pub scaling_list_4x4: [[u8; 16]; 6],
	/// The 8x8 lists.
	pub scaling_list_8x8: [[u8; 64]; 6],
	/// The 16x16 lists, upsampled from 8x8.
	pub scaling_list_16x16: [[u8; 64]; 6],
	/// The 32x32 lists, upsampled from 8x8.
	pub scaling_list_32x32: [[u8; 64]; 6],
}

impl Default for ScalingLists {
	/// The default lists of Tables 7-5 and 7-6, which a scaling list not signalled infers.
	fn default() -> Self {
		let large = std::array::from_fn(|matrix| if matrix < 3 { DEFAULT_INTRA } else { DEFAULT_INTER });
		Self {
			// 7.4.5: a DC coefficient inferred with its default list is 16.
			scaling_list_dc_coef_minus8_16x16: [8; 6],
			scaling_list_dc_coef_minus8_32x32: [8; 6],
			scaling_list_4x4: [DEFAULT_4X4; 6],
			scaling_list_8x8: large,
			scaling_list_16x16: large,
			scaling_list_32x32: large,
		}
	}
}

impl ScalingLists {
	/// The list of `size_id` 1 to 3 under `matrix`, with its DC coefficient where it has one.
	fn large(&mut self, size_id: usize, matrix: usize) -> (&mut [u8; 64], Option<&mut i16>) {
		match size_id {
			1 => (&mut self.scaling_list_8x8[matrix], None),
			2 => (
				&mut self.scaling_list_16x16[matrix],
				Some(&mut self.scaling_list_dc_coef_minus8_16x16[matrix]),
			),
			_ => (
				&mut self.scaling_list_32x32[matrix],
				Some(&mut self.scaling_list_dc_coef_minus8_32x32[matrix]),
			),
		}
	}

	/// Sets the list of `size_id` under `matrix` to its default.
	fn set_default(&mut self, size_id: usize, matrix: usize) {
		match size_id {
			0 => self.scaling_list_4x4[matrix] = DEFAULT_4X4,
			_ => {
				let (list, dc) = self.large(size_id, matrix);
				*list = if matrix < 3 { DEFAULT_INTRA } else { DEFAULT_INTER };
				if let Some(dc) = dc {
					*dc = 8;
				}
			}
		}
	}

	/// Sets the list of `size_id` under `matrix` to the one under `reference` (7-42).
	fn copy(&mut self, size_id: usize, matrix: usize, reference: usize) {
		match size_id {
			0 => self.scaling_list_4x4[matrix] = self.scaling_list_4x4[reference],
			_ => {
				let (list, dc) = self.large(size_id, reference);
				let (list, dc) = (*list, dc.copied());
				let (to, to_dc) = self.large(size_id, matrix);
				*to = list;
				if let (Some(to_dc), Some(dc)) = (to_dc, dc) {
					*to_dc = dc;
				}
			}
		}
	}

	/// Reads `scaling_list_data` (7.3.4).
	pub(crate) fn read(r: &mut BitReader) -> Result<Self> {
		let mut lists = Self::default();
		for size_id in 0..4 {
			let step = if size_id == 3 { 3 } else { 1 };
			for matrix in (0..6).step_by(step) {
				let scaling_list_pred_mode_flag = r.read_bit()?;
				if !scaling_list_pred_mode_flag {
					// 7.4.5: the reference is this matrix, meaning the default, or an earlier one.
					let delta = r.read_ue_max::<u32>((matrix / step) as u32)? as usize;
					match delta {
						0 => lists.set_default(size_id, matrix),
						delta => lists.copy(size_id, matrix, matrix - delta * step),
					}
					continue;
				}

				let mut next = 8i32;
				if size_id > 1 {
					let dc = r.read_se_bounded::<i16>(-7, 247)?;
					next = i32::from(dc) + 8;
					if let (_, Some(to)) = lists.large(size_id, matrix) {
						*to = dc;
					}
				}
				let mut coefficients = [0u8; 64];
				let count = if size_id == 0 { 16 } else { 64 };
				for coefficient in &mut coefficients[..count] {
					// 7.4.5 bounds the delta, which keeps the sum from overflowing.
					let delta = r.read_se_bounded::<i32>(-128, 127)?;
					next = (next + delta + 256) % 256;
					*coefficient = next as u8;
				}
				match size_id {
					0 => lists.scaling_list_4x4[matrix].copy_from_slice(&coefficients[..16]),
					_ => *lists.large(size_id, matrix).0 = coefficients,
				}
			}
		}
		// 7.4.5: for 4:4:4, the chroma 32x32 lists are the 16x16 ones upsampled, DC included.
		for matrix in [1, 2, 4, 5] {
			lists.scaling_list_32x32[matrix] = lists.scaling_list_16x16[matrix];
			lists.scaling_list_dc_coef_minus8_32x32[matrix] = lists.scaling_list_dc_coef_minus8_16x16[matrix];
		}
		// 7.4.5: a coefficient of 0 is reserved.
		let coded = (lists.scaling_list_4x4.iter().flatten())
			.chain(lists.scaling_list_8x8.iter().flatten())
			.chain(lists.scaling_list_16x16.iter().flatten())
			.chain(lists.scaling_list_32x32.iter().flatten());
		ensure(coded.copied().all(|value| value > 0), "ScalingList")?;
		Ok(lists)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A list predicted from an earlier matrix copies it, DC coefficient included.
	#[test]
	fn prediction_copies_the_reference() {
		// 16x16 matrix 0 explicit with DC 16 and every delta 0, so all 8; matrix 1 predicted
		// from it. Built as bits: each list's pred_mode_flag, then its syntax.
		let mut bits = String::new();
		let ue = |value: u32| {
			let code = value + 1;
			let len = 32 - code.leading_zeros();
			format!("{}{:0len$b}", "0".repeat(len as usize - 1), code, len = len as usize)
		};
		let se = |value: i32| {
			ue(if value <= 0 {
				(-2 * value) as u32
			} else {
				(2 * value - 1) as u32
			})
		};
		for size_id in 0..4 {
			let step = if size_id == 3 { 3 } else { 1 };
			for matrix in (0..6).step_by(step) {
				match (size_id, matrix) {
					(2, 0) => {
						bits += "1";
						bits += &se(8);
						for _ in 0..64 {
							bits += &se(0);
						}
					}
					(2, 1) => bits += &format!("0{}", ue(1)),
					_ => bits += &format!("0{}", ue(0)),
				}
			}
		}
		bits += "1";
		while !bits.len().is_multiple_of(8) {
			bits.push('0');
		}
		let bytes: Vec<u8> = (bits.as_bytes().chunks(8))
			.map(|chunk| u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 2).unwrap())
			.collect();
		let lists = ScalingLists::read(&mut BitReader::new(&bytes)).unwrap();
		assert_eq!(lists.scaling_list_16x16[0], [16; 64]);
		assert_eq!(lists.scaling_list_16x16[1], [16; 64]);
		assert_eq!(lists.scaling_list_dc_coef_minus8_16x16[1], 8);
		assert_eq!(lists.scaling_list_16x16[2], DEFAULT_INTRA);
		// The 4:4:4 chroma 32x32 list follows its 16x16 one.
		assert_eq!(lists.scaling_list_32x32[1], [16; 64]);
		assert_eq!(lists.scaling_list_dc_coef_minus8_32x32[1], 8);
		assert_eq!(lists.scaling_list_32x32[0], DEFAULT_INTRA);
	}

	/// A reference before the first matrix is refused rather than wrapping.
	#[test]
	fn a_reference_before_the_first_matrix_is_refused() {
		// 4x4 matrix 0: pred_mode_flag 0, then scaling_list_pred_matrix_id_delta 1.
		let bytes = [0b0010_0000];
		assert!(ScalingLists::read(&mut BitReader::new(&bytes)).is_err());
	}
}
