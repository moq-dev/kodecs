//! The decoder's constant tables, from the H.264 spec.
//!
//! The CAVLC code tables (`COEFF_TOKEN`, `TOTAL_ZEROS`, `TOTAL_ZEROS_DC`, and `RUN_BEFORE`) are
//! Tables 9-5, 9-7 to 9-9, and 9-10 as OpenH264's encoder (`encoder_data_tables.cpp`) lays them
//! out, as (code, length) pairs:
//!
//! Copyright (c) 2013, Cisco Systems. All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without modification, are
//! permitted provided that the following conditions are met:
//!
//! * Redistributions of source code must retain the above copyright notice, this list of
//!   conditions and the following disclaimer.
//! * Redistributions in binary form must reproduce the above copyright notice, this list of
//!   conditions and the following disclaimer in the documentation and/or other materials
//!   provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS
//! OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
//! COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
//! EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR
//! TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
//! SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

/// `coeff_token` (Table 9-5): `[nC class][4 * TotalCoeff + TrailingOnes]` as (code, length),
/// length 0 where no code exists. The classes are 0..2, 2..4, 4..8, 8 and up, and -1 (chroma DC).
pub const COEFF_TOKEN: [[(u8, u8); 68]; 5] = flatten(COEFF_TOKEN_BY_COUNT);

const fn flatten(table: [[[(u8, u8); 4]; 17]; 5]) -> [[(u8, u8); 68]; 5] {
	let mut flat = [[(0, 0); 68]; 5];
	let mut class = 0;
	while class < 5 {
		let mut i = 0;
		while i < 68 {
			flat[class][i] = table[class][i / 4][i % 4];
			i += 1;
		}
		class += 1;
	}
	flat
}

/// [`COEFF_TOKEN`] as the spec lays it out: `[nC class][TotalCoeff][TrailingOnes]`.
const COEFF_TOKEN_BY_COUNT: [[[(u8, u8); 4]; 17]; 5] = [
	[
		[(1, 1), (0, 0), (0, 0), (0, 0)],
		[(5, 6), (1, 2), (0, 0), (0, 0)],
		[(7, 8), (4, 6), (1, 3), (0, 0)],
		[(7, 9), (6, 8), (5, 7), (3, 5)],
		[(7, 10), (6, 9), (5, 8), (3, 6)],
		[(7, 11), (6, 10), (5, 9), (4, 7)],
		[(15, 13), (6, 11), (5, 10), (4, 8)],
		[(11, 13), (14, 13), (5, 11), (4, 9)],
		[(8, 13), (10, 13), (13, 13), (4, 10)],
		[(15, 14), (14, 14), (9, 13), (4, 11)],
		[(11, 14), (10, 14), (13, 14), (12, 13)],
		[(15, 15), (14, 15), (9, 14), (12, 14)],
		[(11, 15), (10, 15), (13, 15), (8, 14)],
		[(15, 16), (1, 15), (9, 15), (12, 15)],
		[(11, 16), (14, 16), (13, 16), (8, 15)],
		[(7, 16), (10, 16), (9, 16), (12, 16)],
		[(4, 16), (6, 16), (5, 16), (8, 16)],
	],
	[
		[(3, 2), (0, 0), (0, 0), (0, 0)],
		[(11, 6), (2, 2), (0, 0), (0, 0)],
		[(7, 6), (7, 5), (3, 3), (0, 0)],
		[(7, 7), (10, 6), (9, 6), (5, 4)],
		[(7, 8), (6, 6), (5, 6), (4, 4)],
		[(4, 8), (6, 7), (5, 7), (6, 5)],
		[(7, 9), (6, 8), (5, 8), (8, 6)],
		[(15, 11), (6, 9), (5, 9), (4, 6)],
		[(11, 11), (14, 11), (13, 11), (4, 7)],
		[(15, 12), (10, 11), (9, 11), (4, 9)],
		[(11, 12), (14, 12), (13, 12), (12, 11)],
		[(8, 12), (10, 12), (9, 12), (8, 11)],
		[(15, 13), (14, 13), (13, 13), (12, 12)],
		[(11, 13), (10, 13), (9, 13), (12, 13)],
		[(7, 13), (11, 14), (6, 13), (8, 13)],
		[(9, 14), (8, 14), (10, 14), (1, 13)],
		[(7, 14), (6, 14), (5, 14), (4, 14)],
	],
	[
		[(15, 4), (0, 0), (0, 0), (0, 0)],
		[(15, 6), (14, 4), (0, 0), (0, 0)],
		[(11, 6), (15, 5), (13, 4), (0, 0)],
		[(8, 6), (12, 5), (14, 5), (12, 4)],
		[(15, 7), (10, 5), (11, 5), (11, 4)],
		[(11, 7), (8, 5), (9, 5), (10, 4)],
		[(9, 7), (14, 6), (13, 6), (9, 4)],
		[(8, 7), (10, 6), (9, 6), (8, 4)],
		[(15, 8), (14, 7), (13, 7), (13, 5)],
		[(11, 8), (14, 8), (10, 7), (12, 6)],
		[(15, 9), (10, 8), (13, 8), (12, 7)],
		[(11, 9), (14, 9), (9, 8), (12, 8)],
		[(8, 9), (10, 9), (13, 9), (8, 8)],
		[(13, 10), (7, 9), (9, 9), (12, 9)],
		[(9, 10), (12, 10), (11, 10), (10, 10)],
		[(5, 10), (8, 10), (7, 10), (6, 10)],
		[(1, 10), (4, 10), (3, 10), (2, 10)],
	],
	[
		[(3, 6), (0, 0), (0, 0), (0, 0)],
		[(0, 6), (1, 6), (0, 0), (0, 0)],
		[(4, 6), (5, 6), (6, 6), (0, 0)],
		[(8, 6), (9, 6), (10, 6), (11, 6)],
		[(12, 6), (13, 6), (14, 6), (15, 6)],
		[(16, 6), (17, 6), (18, 6), (19, 6)],
		[(20, 6), (21, 6), (22, 6), (23, 6)],
		[(24, 6), (25, 6), (26, 6), (27, 6)],
		[(28, 6), (29, 6), (30, 6), (31, 6)],
		[(32, 6), (33, 6), (34, 6), (35, 6)],
		[(36, 6), (37, 6), (38, 6), (39, 6)],
		[(40, 6), (41, 6), (42, 6), (43, 6)],
		[(44, 6), (45, 6), (46, 6), (47, 6)],
		[(48, 6), (49, 6), (50, 6), (51, 6)],
		[(52, 6), (53, 6), (54, 6), (55, 6)],
		[(56, 6), (57, 6), (58, 6), (59, 6)],
		[(60, 6), (61, 6), (62, 6), (63, 6)],
	],
	[
		[(1, 2), (0, 0), (0, 0), (0, 0)],
		[(7, 6), (1, 1), (0, 0), (0, 0)],
		[(4, 6), (6, 6), (1, 3), (0, 0)],
		[(3, 6), (3, 7), (2, 7), (5, 6)],
		[(2, 6), (3, 8), (2, 8), (0, 7)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
		[(0, 0), (0, 0), (0, 0), (0, 0)],
	],
];

/// `total_zeros` of 4x4 blocks (Tables 9-7 and 9-8): `[TotalCoeff][total_zeros]` as (code,
/// length), for TotalCoeff 1 to 15.
pub const TOTAL_ZEROS: [[(u8, u8); 16]; 16] = [
	[(0, 0); 16],
	[
		(1, 1),
		(3, 3),
		(2, 3),
		(3, 4),
		(2, 4),
		(3, 5),
		(2, 5),
		(3, 6),
		(2, 6),
		(3, 7),
		(2, 7),
		(3, 8),
		(2, 8),
		(3, 9),
		(2, 9),
		(1, 9),
	],
	[
		(7, 3),
		(6, 3),
		(5, 3),
		(4, 3),
		(3, 3),
		(5, 4),
		(4, 4),
		(3, 4),
		(2, 4),
		(3, 5),
		(2, 5),
		(3, 6),
		(2, 6),
		(1, 6),
		(0, 6),
		(0, 0),
	],
	[
		(5, 4),
		(7, 3),
		(6, 3),
		(5, 3),
		(4, 4),
		(3, 4),
		(4, 3),
		(3, 3),
		(2, 4),
		(3, 5),
		(2, 5),
		(1, 6),
		(1, 5),
		(0, 6),
		(0, 0),
		(0, 0),
	],
	[
		(3, 5),
		(7, 3),
		(5, 4),
		(4, 4),
		(6, 3),
		(5, 3),
		(4, 3),
		(3, 4),
		(3, 3),
		(2, 4),
		(2, 5),
		(1, 5),
		(0, 5),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(5, 4),
		(4, 4),
		(3, 4),
		(7, 3),
		(6, 3),
		(5, 3),
		(4, 3),
		(3, 3),
		(2, 4),
		(1, 5),
		(1, 4),
		(0, 5),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(1, 6),
		(1, 5),
		(7, 3),
		(6, 3),
		(5, 3),
		(4, 3),
		(3, 3),
		(2, 3),
		(1, 4),
		(1, 3),
		(0, 6),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(1, 6),
		(1, 5),
		(5, 3),
		(4, 3),
		(3, 3),
		(3, 2),
		(2, 3),
		(1, 4),
		(1, 3),
		(0, 6),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(1, 6),
		(1, 4),
		(1, 5),
		(3, 3),
		(3, 2),
		(2, 2),
		(2, 3),
		(1, 3),
		(0, 6),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(1, 6),
		(0, 6),
		(1, 4),
		(3, 2),
		(2, 2),
		(1, 3),
		(1, 2),
		(1, 5),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(1, 5),
		(0, 5),
		(1, 3),
		(3, 2),
		(2, 2),
		(1, 2),
		(1, 4),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(0, 4),
		(1, 4),
		(1, 3),
		(2, 3),
		(1, 1),
		(3, 3),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(0, 4),
		(1, 4),
		(1, 2),
		(1, 1),
		(1, 3),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(0, 3),
		(1, 3),
		(1, 1),
		(1, 2),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(0, 2),
		(1, 2),
		(1, 1),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(0, 1),
		(1, 1),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
];

/// `total_zeros` of 4:2:0 chroma DC blocks (Table 9-9a): `[TotalCoeff][total_zeros]`, for
/// TotalCoeff 1 to 3.
pub const TOTAL_ZEROS_DC: [[(u8, u8); 4]; 4] = [
	[(0, 0), (0, 0), (0, 0), (0, 0)],
	[(1, 1), (1, 2), (1, 3), (0, 3)],
	[(1, 1), (1, 2), (0, 2), (0, 0)],
	[(1, 1), (0, 1), (0, 0), (0, 0)],
];

/// `run_before` (Table 9-10): `[Min(zerosLeft, 7)][run_before]`, for zerosLeft 1 and up.
pub const RUN_BEFORE: [[(u8, u8); 15]; 8] = [
	[(0, 0); 15],
	[
		(1, 1),
		(0, 1),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(1, 1),
		(1, 2),
		(0, 2),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(3, 2),
		(2, 2),
		(1, 2),
		(0, 2),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(3, 2),
		(2, 2),
		(1, 2),
		(1, 3),
		(0, 3),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(3, 2),
		(2, 2),
		(3, 3),
		(2, 3),
		(1, 3),
		(0, 3),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(3, 2),
		(0, 3),
		(1, 3),
		(3, 3),
		(2, 3),
		(5, 3),
		(4, 3),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
		(0, 0),
	],
	[
		(7, 3),
		(6, 3),
		(5, 3),
		(4, 3),
		(3, 3),
		(2, 3),
		(1, 3),
		(1, 4),
		(1, 5),
		(1, 6),
		(1, 7),
		(1, 8),
		(1, 9),
		(1, 10),
		(1, 11),
	],
];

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
