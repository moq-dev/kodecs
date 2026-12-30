//! CAVLC block syntax shared with the encoder (9.2).
#![forbid(unsafe_code)]

#[cfg(any(feature = "internals", all(test, feature = "encode")))]
pub use crate::api::CavlcBlock as Block;

#[cfg(any(feature = "internals", all(test, feature = "encode")))]
pub fn residual_block(
	r: &mut crate::BitReader,
	nc: i32,
	kind: Block,
	extended_levels: bool,
	coeff: &mut [i32; 16],
) -> Result<u8, crate::Error> {
	crate::api::decode_residual_block(r.rattle(), nc, kind, extended_levels, coeff)
}

#[cfg(test)]
mod test;
