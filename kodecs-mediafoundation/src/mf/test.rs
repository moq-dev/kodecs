use super::*;
use crate::policy::crop;

/// A decoder that falls back to software returns pictures in system memory.
/// Real streams reach this only on a GPU that cannot decode them.
#[test]
#[ignore = "requires Media Foundation hardware MFT"]
fn software_pictures_reach_a_texture() {
	let _com = Com::new().unwrap();
	let coded: Vec<u8> = (0..64 * 48 * 3 / 2).map(|at: u32| (at * 7 % 251) as u8).collect();
	let buffer = memory(coded.len(), |out| out.copy_from_slice(&coded)).unwrap();
	let sample = sample(&buffer, 0, 1, false).unwrap();
	let crop = crop((64, 48), Some((2, 4, 60, 40))).unwrap();
	let texture = Texture::copy_from(&d3d11::device().unwrap(), &sample, crop).unwrap();
	assert_eq!(texture.to_nv12().unwrap(), crop.pack(&coded).unwrap());
}
