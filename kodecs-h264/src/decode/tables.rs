//! The decoder's constant tables, from the H.264 spec.
//!
//! The CAVLC code tables are transcribed in the spec's own layout, each code as the spec
//! writes it, and converted to (code, length) pairs at compile time.

/// `coeff_token` (Table 9-5): `[nC class][4 * TotalCoeff + TrailingOnes]` as (code, length),
/// length 0 where no code exists. The classes are 0..2, 2..4, 4..8, 8 and up, and -1 (chroma DC).
pub const COEFF_TOKEN: [[(u8, u8); 68]; 5] = coeff_token(COEFF_TOKEN_ROWS);

/// `total_zeros` of 4x4 blocks (Tables 9-7 and 9-8): `[TotalCoeff][total_zeros]` as (code,
/// length), for TotalCoeff 1 to 15.
pub const TOTAL_ZEROS: [[(u8, u8); 16]; 16] = transpose(TOTAL_ZEROS_ROWS);

/// `total_zeros` of 4:2:0 chroma DC blocks (Table 9-9a): `[TotalCoeff][total_zeros]`, for
/// TotalCoeff 1 to 3.
pub const TOTAL_ZEROS_DC: [[(u8, u8); 4]; 4] = transpose(TOTAL_ZEROS_DC_ROWS);

/// `run_before` (Table 9-10): `[Min(zerosLeft, 7)][run_before]`, for zerosLeft 1 and up.
pub const RUN_BEFORE: [[(u8, u8); 15]; 8] = transpose(RUN_BEFORE_ROWS);

/// Table 9-5 row by row: TrailingOnes, TotalCoeff, then the code for each nC class in the
/// spec's column order (0..2, 2..4, 4..8, 8 and up, -1), `-` where none exists.
#[rustfmt::skip]
const COEFF_TOKEN_ROWS: [(usize, usize, [&str; 5]); 62] = [
	(0, 0, ["1", "11", "1111", "0000 11", "01"]),
	(0, 1, ["0001 01", "0010 11", "0011 11", "0000 00", "0001 11"]),
	(1, 1, ["01", "10", "1110", "0000 01", "1"]),
	(0, 2, ["0000 0111", "0001 11", "0010 11", "0001 00", "0001 00"]),
	(1, 2, ["0001 00", "0011 1", "0111 1", "0001 01", "0001 10"]),
	(2, 2, ["001", "011", "1101", "0001 10", "001"]),
	(0, 3, ["0000 0011 1", "0000 111", "0010 00", "0010 00", "0000 11"]),
	(1, 3, ["0000 0110", "0010 10", "0110 0", "0010 01", "0000 011"]),
	(2, 3, ["0000 101", "0010 01", "0111 0", "0010 10", "0000 010"]),
	(3, 3, ["0001 1", "0101", "1100", "0010 11", "0001 01"]),
	(0, 4, ["0000 0001 11", "0000 0111", "0001 111", "0011 00", "0000 10"]),
	(1, 4, ["0000 0011 0", "0001 10", "0101 0", "0011 01", "0000 0011"]),
	(2, 4, ["0000 0101", "0001 01", "0101 1", "0011 10", "0000 0010"]),
	(3, 4, ["0000 11", "0100", "1011", "0011 11", "0000 000"]),
	(0, 5, ["0000 0000 111", "0000 0100", "0001 011", "0100 00", "-"]),
	(1, 5, ["0000 0001 10", "0000 110", "0100 0", "0100 01", "-"]),
	(2, 5, ["0000 0010 1", "0000 101", "0100 1", "0100 10", "-"]),
	(3, 5, ["0000 100", "0011 0", "1010", "0100 11", "-"]),
	(0, 6, ["0000 0000 0111 1", "0000 0011 1", "0001 001", "0101 00", "-"]),
	(1, 6, ["0000 0000 110", "0000 0110", "0011 10", "0101 01", "-"]),
	(2, 6, ["0000 0001 01", "0000 0101", "0011 01", "0101 10", "-"]),
	(3, 6, ["0000 0100", "0010 00", "1001", "0101 11", "-"]),
	(0, 7, ["0000 0000 0101 1", "0000 0001 111", "0001 000", "0110 00", "-"]),
	(1, 7, ["0000 0000 0111 0", "0000 0011 0", "0010 10", "0110 01", "-"]),
	(2, 7, ["0000 0000 101", "0000 0010 1", "0010 01", "0110 10", "-"]),
	(3, 7, ["0000 0010 0", "0001 00", "1000", "0110 11", "-"]),
	(0, 8, ["0000 0000 0100 0", "0000 0001 011", "0000 1111", "0111 00", "-"]),
	(1, 8, ["0000 0000 0101 0", "0000 0001 110", "0001 110", "0111 01", "-"]),
	(2, 8, ["0000 0000 0110 1", "0000 0001 101", "0001 101", "0111 10", "-"]),
	(3, 8, ["0000 0001 00", "0000 100", "0110 1", "0111 11", "-"]),
	(0, 9, ["0000 0000 0011 11", "0000 0000 1111", "0000 1011", "1000 00", "-"]),
	(1, 9, ["0000 0000 0011 10", "0000 0001 010", "0000 1110", "1000 01", "-"]),
	(2, 9, ["0000 0000 0100 1", "0000 0001 001", "0001 010", "1000 10", "-"]),
	(3, 9, ["0000 0000 100", "0000 0010 0", "0011 00", "1000 11", "-"]),
	(0, 10, ["0000 0000 0010 11", "0000 0000 1011", "0000 0111 1", "1001 00", "-"]),
	(1, 10, ["0000 0000 0010 10", "0000 0000 1110", "0000 1010", "1001 01", "-"]),
	(2, 10, ["0000 0000 0011 01", "0000 0000 1101", "0000 1101", "1001 10", "-"]),
	(3, 10, ["0000 0000 0110 0", "0000 0001 100", "0001 100", "1001 11", "-"]),
	(0, 11, ["0000 0000 0001 111", "0000 0000 1000", "0000 0101 1", "1010 00", "-"]),
	(1, 11, ["0000 0000 0001 110", "0000 0000 1010", "0000 0111 0", "1010 01", "-"]),
	(2, 11, ["0000 0000 0010 01", "0000 0000 1001", "0000 1001", "1010 10", "-"]),
	(3, 11, ["0000 0000 0011 00", "0000 0001 000", "0000 1100", "1010 11", "-"]),
	(0, 12, ["0000 0000 0001 011", "0000 0000 0111 1", "0000 0100 0", "1011 00", "-"]),
	(1, 12, ["0000 0000 0001 010", "0000 0000 0111 0", "0000 0101 0", "1011 01", "-"]),
	(2, 12, ["0000 0000 0001 101", "0000 0000 0110 1", "0000 0110 1", "1011 10", "-"]),
	(3, 12, ["0000 0000 0010 00", "0000 0000 1100", "0000 1000", "1011 11", "-"]),
	(0, 13, ["0000 0000 0000 1111", "0000 0000 0101 1", "0000 0011 01", "1100 00", "-"]),
	(1, 13, ["0000 0000 0000 001", "0000 0000 0101 0", "0000 0011 1", "1100 01", "-"]),
	(2, 13, ["0000 0000 0001 001", "0000 0000 0100 1", "0000 0100 1", "1100 10", "-"]),
	(3, 13, ["0000 0000 0001 100", "0000 0000 0110 0", "0000 0110 0", "1100 11", "-"]),
	(0, 14, ["0000 0000 0000 1011", "0000 0000 0011 1", "0000 0010 01", "1101 00", "-"]),
	(1, 14, ["0000 0000 0000 1110", "0000 0000 0010 11", "0000 0011 00", "1101 01", "-"]),
	(2, 14, ["0000 0000 0000 1101", "0000 0000 0011 0", "0000 0010 11", "1101 10", "-"]),
	(3, 14, ["0000 0000 0001 000", "0000 0000 0100 0", "0000 0010 10", "1101 11", "-"]),
	(0, 15, ["0000 0000 0000 0111", "0000 0000 0010 01", "0000 0001 01", "1110 00", "-"]),
	(1, 15, ["0000 0000 0000 1010", "0000 0000 0010 00", "0000 0010 00", "1110 01", "-"]),
	(2, 15, ["0000 0000 0000 1001", "0000 0000 0010 10", "0000 0001 11", "1110 10", "-"]),
	(3, 15, ["0000 0000 0000 1100", "0000 0000 0000 1", "0000 0001 10", "1110 11", "-"]),
	(0, 16, ["0000 0000 0000 0100", "0000 0000 0001 11", "0000 0000 01", "1111 00", "-"]),
	(1, 16, ["0000 0000 0000 0110", "0000 0000 0001 10", "0000 0001 00", "1111 01", "-"]),
	(2, 16, ["0000 0000 0000 0101", "0000 0000 0001 01", "0000 0000 11", "1111 10", "-"]),
	(3, 16, ["0000 0000 0000 1000", "0000 0000 0001 00", "0000 0000 10", "1111 11", "-"]),
];

/// Tables 9-7 and 9-8 side by side: a row per `total_zeros`, a column per TotalCoeff from 1 to
/// 15, `-` where the spec leaves the cell blank.
#[rustfmt::skip]
const TOTAL_ZEROS_ROWS: [[&str; 15]; 16] = [
	["1", "111", "0101", "0001 1", "0101", "0000 01", "0000 01", "0000 01", "0000 01", "0000 1", "0000", "0000", "000", "00", "0"],
	["011", "110", "111", "111", "0100", "0000 1", "0000 1", "0001", "0000 00", "0000 0", "0001", "0001", "001", "01", "1"],
	["010", "101", "110", "0101", "0011", "111", "101", "0000 1", "0001", "001", "001", "01", "1", "1", "-"],
	["0011", "100", "101", "0100", "111", "110", "100", "011", "11", "11", "010", "1", "01", "-", "-"],
	["0010", "011", "0100", "110", "110", "101", "011", "11", "10", "10", "1", "001", "-", "-", "-"],
	["0001 1", "0101", "0011", "101", "101", "100", "11", "10", "001", "01", "011", "-", "-", "-", "-"],
	["0001 0", "0100", "100", "100", "100", "011", "010", "010", "01", "0001", "-", "-", "-", "-", "-"],
	["0000 11", "0011", "011", "0011", "011", "010", "0001", "001", "0000 1", "-", "-", "-", "-", "-", "-"],
	["0000 10", "0010", "0010", "011", "0010", "0001", "001", "0000 00", "-", "-", "-", "-", "-", "-", "-"],
	["0000 011", "0001 1", "0001 1", "0010", "0000 1", "001", "0000 00", "-", "-", "-", "-", "-", "-", "-", "-"],
	["0000 010", "0001 0", "0001 0", "0001 0", "0001", "0000 00", "-", "-", "-", "-", "-", "-", "-", "-", "-"],
	["0000 0011", "0000 11", "0000 01", "0000 1", "0000 0", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-"],
	["0000 0010", "0000 10", "0000 1", "0000 0", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-"],
	["0000 0001 1", "0000 01", "0000 00", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-"],
	["0000 0001 0", "0000 00", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-"],
	["0000 0000 1", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-"],
];

/// Table 9-9a: a row per `total_zeros`, a column per TotalCoeff from 1 to 3.
#[rustfmt::skip]
const TOTAL_ZEROS_DC_ROWS: [[&str; 3]; 4] = [
	["1", "1", "1"],
	["01", "01", "0"],
	["001", "00", "-"],
	["000", "-", "-"],
];

/// Table 9-10: a row per `run_before`, a column per zerosLeft from 1 to 6, then above 6.
#[rustfmt::skip]
const RUN_BEFORE_ROWS: [[&str; 7]; 15] = [
	["1", "1", "11", "11", "11", "11", "111"],
	["0", "01", "10", "10", "10", "000", "110"],
	["-", "00", "01", "01", "011", "001", "101"],
	["-", "-", "00", "001", "010", "011", "100"],
	["-", "-", "-", "000", "001", "010", "011"],
	["-", "-", "-", "-", "000", "101", "010"],
	["-", "-", "-", "-", "-", "100", "001"],
	["-", "-", "-", "-", "-", "-", "0001"],
	["-", "-", "-", "-", "-", "-", "00001"],
	["-", "-", "-", "-", "-", "-", "000001"],
	["-", "-", "-", "-", "-", "-", "0000001"],
	["-", "-", "-", "-", "-", "-", "00000001"],
	["-", "-", "-", "-", "-", "-", "000000001"],
	["-", "-", "-", "-", "-", "-", "0000000001"],
	["-", "-", "-", "-", "-", "-", "00000000001"],
];

/// A code as the spec writes it, such as `0001 01`, as (code, length); `-` is no code, (0, 0).
const fn vlc(code: &str) -> (u8, u8) {
	let bytes = code.as_bytes();
	if bytes.len() == 1 && bytes[0] == b'-' {
		return (0, 0);
	}
	let (mut value, mut len) = (0u32, 0u8);
	let mut i = 0;
	while i < bytes.len() {
		match bytes[i] {
			b'0' | b'1' => {
				value = value << 1 | (bytes[i] - b'0') as u32;
				len += 1;
			}
			b' ' => {}
			_ => panic!("a code holds only 0, 1, and spaces"),
		}
		i += 1;
	}
	assert!(
		len > 0 && value <= u8::MAX as u32,
		"every code is nonempty and fits a u8"
	);
	(value as u8, len)
}

/// Table 9-5's rows placed by TotalCoeff and TrailingOnes, each cell set once.
const fn coeff_token(rows: [(usize, usize, [&str; 5]); 62]) -> [[(u8, u8); 68]; 5] {
	let mut table = [[(0, 0); 68]; 5];
	let mut row = 0;
	while row < rows.len() {
		let (trailing_ones, total_coeff, codes) = rows[row];
		let mut class = 0;
		while class < 5 {
			let at = 4 * total_coeff + trailing_ones;
			assert!(table[class][at].1 == 0, "each cell appears once");
			table[class][at] = vlc(codes[class]);
			class += 1;
		}
		row += 1;
	}
	table
}

/// A spec table's rows (one per value) as `[column + 1][value]`, row 0 empty, since every
/// table here starts its columns at 1.
const fn transpose<const ROWS: usize, const COLS: usize, const OUT: usize>(
	rows: [[&str; COLS]; ROWS],
) -> [[(u8, u8); ROWS]; OUT] {
	assert!(OUT == COLS + 1, "a column per output row past the first");
	let mut table = [[(0, 0); ROWS]; OUT];
	let mut row = 0;
	while row < ROWS {
		let mut col = 0;
		while col < COLS {
			table[col + 1][row] = vlc(rows[row][col]);
			col += 1;
		}
		row += 1;
	}
	table
}

/// `coded_block_pattern` of Intra_4x4 macroblocks by `codeNum` (Table 9-4, ChromaArrayType 1).
pub const CBP_INTRA: [u8; 48] = [
	47, 31, 15, 0, 23, 27, 29, 30, 7, 11, 13, 14, 39, 43, 45, 46, 16, 3, 5, 10, 12, 19, 21, 26, 28, 35, 37, 42, 44, 1,
	2, 4, 8, 17, 18, 20, 24, 6, 9, 22, 25, 32, 33, 34, 36, 40, 38, 41,
];

/// `coded_block_pattern` of Inter macroblocks by `codeNum` (Table 9-4, ChromaArrayType 1).
pub const CBP_INTER: [u8; 48] = [
	0, 16, 1, 2, 4, 8, 32, 3, 5, 10, 12, 15, 47, 7, 11, 13, 14, 6, 9, 31, 35, 37, 42, 44, 33, 34, 36, 40, 39, 43, 45,
	46, 17, 18, 20, 24, 19, 21, 26, 28, 23, 27, 29, 30, 22, 25, 38, 41,
];

/// The 4x4 zig-zag scan (Table 8-13, frame): scan position to raster index.
pub const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

/// `QPC` for `qPI` of 30 to 51 (Table 8-15); below 30 `QPC` equals `qPI`.
const CHROMA_QP: [u8; 22] = [
	29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
];

/// `QPC` for 8-bit chroma from `qPI`, which the caller has clipped to 0..=51 (Table 8-15).
pub fn chroma_qp(qpi: i32) -> i32 {
	if qpi < 30 {
		qpi
	} else {
		i32::from(CHROMA_QP[(qpi - 30) as usize])
	}
}

/// `normAdjust4x4`'s `v` (8-315): by `qP % 6`, for positions (even, even), (odd, odd), and the
/// rest.
pub const NORM_ADJUST: [[i32; 3]; 6] = [
	[10, 16, 13],
	[11, 18, 14],
	[13, 20, 16],
	[14, 23, 18],
	[16, 25, 20],
	[18, 29, 23],
];

/// Which column of [`NORM_ADJUST`] each raster position of a 4x4 block takes.
pub const NORM_CLASS: [u8; 16] = [0, 2, 0, 2, 2, 1, 2, 1, 0, 2, 0, 2, 2, 1, 2, 1];

/// `α'` by `indexA` (Table 8-16).
pub const ALPHA: [u8; 52] = [
	0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 5, 6, 7, 8, 9, 10, 12, 13, 15, 17, 20, 22, 25, 28, 32, 36,
	40, 45, 50, 56, 63, 71, 80, 90, 101, 113, 127, 144, 162, 182, 203, 226, 255, 255,
];

/// `β'` by `indexB` (Table 8-16).
pub const BETA: [u8; 52] = [
	0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11,
	11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 16, 17, 17, 18, 18,
];

/// `tC0'` by `indexA` for bS 1 to 3 (Table 8-17).
pub const TC0: [[u8; 3]; 52] = [
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 0],
	[0, 0, 1],
	[0, 0, 1],
	[0, 0, 1],
	[0, 0, 1],
	[0, 1, 1],
	[0, 1, 1],
	[1, 1, 1],
	[1, 1, 1],
	[1, 1, 1],
	[1, 1, 1],
	[1, 1, 2],
	[1, 1, 2],
	[1, 1, 2],
	[1, 1, 2],
	[1, 2, 3],
	[1, 2, 3],
	[2, 2, 3],
	[2, 2, 4],
	[2, 3, 4],
	[2, 3, 4],
	[3, 3, 5],
	[3, 4, 6],
	[3, 4, 6],
	[4, 5, 7],
	[4, 5, 8],
	[4, 6, 9],
	[5, 7, 10],
	[6, 8, 11],
	[6, 8, 13],
	[7, 10, 14],
	[8, 11, 16],
	[9, 12, 18],
	[10, 13, 20],
	[11, 15, 23],
	[13, 17, 25],
];

#[cfg(test)]
mod tests {
	use super::*;

	/// Asserts no code is a prefix of another, and returns the share of the code space the codes
	/// fill (the Kraft sum), so a mistyped code shows as an overlap or a hole the spec lacks.
	fn kraft(codes: &[(u8, u8)]) -> f64 {
		let codes: Vec<_> = codes.iter().copied().filter(|&(_, len)| len > 0).collect();
		for (i, &(a, la)) in codes.iter().enumerate() {
			for &(b, lb) in &codes[i + 1..] {
				let len = la.min(lb);
				assert!(
					(u32::from(a) >> (la - len)) != (u32::from(b) >> (lb - len)),
					"codes {a:0la$b} and {b:0lb$b} overlap",
					la = la as usize,
					lb = lb as usize
				);
			}
		}
		codes.iter().map(|&(_, len)| 0.5f64.powi(len.into())).sum()
	}

	/// Checks that every table is prefix-free and leaves unused exactly the code space the spec
	/// leaves unused, `2^-gap` of it (no gap with `None`).
	fn check(name: &str, table: &[(u8, u8)], gap: Option<i32>) {
		let want = 1.0 - gap.map_or(0.0, |gap| 2f64.powi(-gap));
		let sum = kraft(table);
		assert!((sum - want).abs() < 1e-12, "{name}: {sum}");
	}

	#[test]
	fn prefix_free() {
		// The all-zero codes past the longest are unused: 15 bits for 0 <= nC < 2, 13 for
		// 2 <= nC < 4, 10 for 4 <= nC < 8, and the two 6-bit codes the fixed-length class skips.
		let gaps = [Some(15), Some(13), Some(10), Some(5), None];
		for (class, table) in COEFF_TOKEN.iter().enumerate() {
			check(&format!("coeff_token class {class}"), table, gaps[class]);
		}
		for (tc, table) in TOTAL_ZEROS.iter().enumerate().skip(1) {
			// 0000 0000 0 is unused for TotalCoeff 1.
			check(&format!("total_zeros {tc}"), table, (tc == 1).then_some(9));
		}
		for (tc, table) in TOTAL_ZEROS_DC.iter().enumerate().skip(1) {
			check(&format!("chroma DC total_zeros {tc}"), table, None);
		}
		for (zeros, table) in RUN_BEFORE.iter().enumerate().skip(1) {
			// The last row's codes stop at 11 bits, leaving 0000 0000 000 unused.
			check(&format!("run_before {zeros}"), table, (zeros == 7).then_some(11));
		}
	}

	/// The CBP tables are permutations of 0..48.
	#[test]
	fn cbp_permutations() {
		for table in [CBP_INTRA, CBP_INTER] {
			let mut seen = [false; 48];
			for cbp in table {
				assert!(!seen[cbp as usize]);
				seen[cbp as usize] = true;
			}
		}
	}
}
