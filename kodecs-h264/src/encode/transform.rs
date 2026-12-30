//! The forward DC transforms and quantization, the inverse of the decoder's scaling and transforms
//! (8.5.6 to 8.5.12) with flat scaling matrices. [`kernels`](super::kernels) has the 4x4 blocks'.

/// Intra 16x16's luma DC: the Hadamard transform of the 16 blocks' DC coefficients, by block in
/// raster order, halved, then quantized into levels in scan order, which the decoder's
/// [`luma_dc`](crate::decode::transform::luma_dc) takes back.
pub fn quant_luma_dc(dc: [i16; 16], qp: i32) -> [i32; 16] {
	crate::api::quant_luma_dc(dc, qp as u8).expect("a QP is at most 51")
}

/// 4:2:0 chroma DC: the 2x2 Hadamard transform of the four blocks' DC coefficients, raster
/// order, quantized at QP'C into raster order, which the decoder's
/// [`chroma_dc`](crate::decode::transform::chroma_dc) takes back.
pub fn quant_chroma_dc(dc: [i16; 4], qp: i32) -> [i32; 4] {
	crate::api::quant_chroma_dc(dc, qp as u8).expect("a QP is at most 51")
}

#[cfg(test)]
mod test;
