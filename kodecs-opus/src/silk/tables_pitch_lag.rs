use crate::silk::tables_other::{silk_uniform4_iCDF, silk_uniform6_iCDF, silk_uniform8_iCDF};

pub static silk_pitch_lag_iCDF: [u8; 32] = [
	253, 250, 244, 233, 212, 182, 150, 131, 120, 110, 98, 85, 72, 60, 49, 40, 32, 25, 19, 15, 13, 11, 9, 8, 7, 6, 5, 4,
	3, 2, 1, 0,
];
pub static silk_pitch_delta_iCDF: [u8; 21] = [
	210, 208, 206, 203, 199, 193, 183, 168, 142, 104, 74, 52, 37, 27, 20, 14, 10, 6, 4, 2, 0,
];
pub static silk_pitch_contour_iCDF: [u8; 34] = [
	223, 201, 183, 167, 152, 138, 124, 111, 98, 88, 79, 70, 62, 56, 50, 44, 39, 35, 31, 27, 24, 21, 18, 16, 14, 12, 10,
	8, 6, 4, 3, 2, 1, 0,
];
pub static silk_pitch_contour_NB_iCDF: [u8; 11] = [188, 176, 155, 138, 119, 97, 67, 43, 26, 10, 0];
pub static silk_pitch_contour_10_ms_iCDF: [u8; 12] = [165, 119, 80, 61, 47, 35, 27, 20, 14, 9, 4, 0];
pub static silk_pitch_contour_10_ms_NB_iCDF: [u8; 3] = [113, 63, 0];

/// Select the lag low bits table for a configured SILK rate.
pub fn pitch_lag_low_bits_icdf(fs_kHz: i32) -> &'static [u8] {
	match fs_kHz {
		8 => &silk_uniform4_iCDF,
		12 => &silk_uniform6_iCDF,
		16 => &silk_uniform8_iCDF,
		_ => unreachable!("unsupported SILK rate {fs_kHz} kHz"),
	}
}

/// Select the contour table for a configured SILK frame.
pub fn pitch_contour_icdf(fs_kHz: i32, nb_subfr: i32) -> &'static [u8] {
	match (fs_kHz, nb_subfr) {
		(8, 2) => &silk_pitch_contour_10_ms_NB_iCDF,
		(8, 4) => &silk_pitch_contour_NB_iCDF,
		(12 | 16, 2) => &silk_pitch_contour_10_ms_iCDF,
		(12 | 16, 4) => &silk_pitch_contour_iCDF,
		_ => unreachable!("unsupported SILK frame at {fs_kHz} kHz with {nb_subfr} subframes"),
	}
}
