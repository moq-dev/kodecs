//! Every in-scope conformance stream through each decoder, bit for bit against its reference
//! output.

use std::sync::OnceLock;

use kodecs_h264_harness::conformance::{self, Archive};
use kodecs_h264_harness::{Decoder, Result};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, openh264::OpenH264};

/// The streams OpenH264 fails. Most output a picture before one that precedes it in output
/// order, since OpenH264 guesses how far to reorder rather than following the DPB; the
/// `decoding state 0x4` ones (`dsBitstreamError`) use High profile tools it lacks.
const OPENH264_FAILS: &[&str] = &[
	"brcm_freh3",
	"brcm_freh8",
	"brcm_freh9",
	"CABA3_Sony_C",
	"CABA3_SVA_B",
	"cabac_mot_frm0_full",
	"CABACI3_Sony_B",
	"CABAST3_Sony_E",
	"CABASTBR3_Sony_B",
	"CACQP3_Sony_D",
	"CANL3_Sony_C",
	"CAPM3_Sony_D",
	"cavlc_mot_frm0_full_B",
	"CAWP5_TOSHIBA_E",
	"CVBS3_Sony_C",
	"CVSE3_Sony_H",
	"CVSEFDFT3_Sony_E",
	"CVWP2_TOSHIBA_E",
	"CVWP3_TOSHIBA_E",
	"CVWP5_TOSHIBA_E",
	"freh1_b",
	"freh12_b",
	"freh2_b",
	"FRExt_MMCO4_Sony_B",
	"FRExt1_Panasonic_D",
	"FRExt3_Panasonic_E",
	"HCAFR2_HHI_A",
	"HCBP1_HHI_A",
	"HCBP2_HHI_A",
	"HCHP1_HHI_B",
	"HCHP2_HHI_A",
	"HCMP1_HHI_A",
	"HPCA_BRCM_C",
	"HPCADQ_BRCM_B",
	"HPCALQ_BRCM_B",
	"HPCANL_BRCM_C",
	"HPCAQ2LQ_BRCM_B",
	"HPCV_BRCM_A",
	"HPCVNL_BRCM_A",
	"MR3_TANDBERG_B",
	"MR4_TANDBERG_C",
	"MR5_TANDBERG_C",
	"SL1_SVA_B",
];

/// Every archive, opened once for all the tests in this binary.
fn archives() -> &'static [Archive] {
	static ARCHIVES: OnceLock<Vec<Archive>> = OnceLock::new();
	ARCHIVES.get_or_init(|| {
		conformance::streams()
			.into_iter()
			.map(|stream| Archive::open(stream).unwrap_or_else(|err| panic!("{}: {err}", stream.name)))
			.collect()
	})
}

/// Checks every stream with a fresh decoder, failing on any stream outside `fails` that fails,
/// and on any inside it that passes, so the list stays exact.
fn check<D: Decoder>(new: impl Fn() -> Result<D>, fails: &[&str]) {
	let mut unexpected = Vec::new();
	for archive in archives() {
		let name = archive.stream.name;
		let result = new().and_then(|mut decoder| archive.check(&mut decoder));
		match (result, fails.contains(&name)) {
			(Ok(_), false) | (Err(_), true) => {}
			(Ok(pictures), true) => unexpected.push(format!(
				"{name}: decoded all {pictures} pictures, but is listed as failing"
			)),
			(Err(err), false) => unexpected.push(format!("{name}: {err}")),
		}
	}
	assert!(
		unexpected.is_empty(),
		"{} streams:\n{}",
		unexpected.len(),
		unexpected.join("\n")
	);
}

/// FFmpeg decodes every stream.
#[test]
fn ffmpeg() {
	check(Ffmpeg::new, &[]);
}

#[test]
fn openh264() {
	check(OpenH264::new, OPENH264_FAILS);
}
