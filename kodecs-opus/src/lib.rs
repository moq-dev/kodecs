//! Opus decoding in safe Rust, ported from scalar libopus 1.6.1.
//!
//! [`Decoder`] supports mono, stereo, and multistream [`Mapping`]s. The [`packet`] module reads
//! packet framing. The mono and stereo [`Encoder`] uses libopus 1.3.1 transpiled by c2rust.

mod encoder;
mod error;
mod safe;

pub use encoder::{Application, Encoder, Signal};
pub use safe::{packet, Decoder, Error, Mapping};

// The transpiled C below is unlinted, so it stays as upstream wrote it.
#[allow(warnings, clippy::all, reason = "transpiled C, kept as upstream wrote it")]
mod externs;
#[allow(warnings, clippy::all, reason = "transpiled C, kept as upstream wrote it")]
mod varargs;

#[allow(warnings, clippy::all, reason = "transpiled C, kept as upstream wrote it")]
mod celt {
	pub mod bands;
	pub mod celt;
	pub mod celt_encoder;
	pub mod celt_lpc;
	pub mod cwrs;
	pub mod entcode;
	pub mod entdec;
	pub mod entenc;
	pub mod kiss_fft;
	pub mod laplace;
	pub mod mathops;
	pub mod mdct;
	pub mod modes;
	pub mod pitch;
	pub mod quant_bands;
	pub mod rate;
	pub mod vq;
	// stuff for structs that do not have a clear home, named after the header files
	pub mod float_cast;
} // mod celt

#[allow(warnings, clippy::all, reason = "transpiled C, kept as upstream wrote it")]
#[allow(
	dangerous_implicit_autorefs,
	reason = "every autoref is through a live, aligned pointer, as upstream compiled it"
)]
mod silk {
	pub mod A2NLSF;
	pub mod HP_variable_cutoff;
	pub mod LPC_analysis_filter;
	pub mod LPC_fit;
	pub mod LPC_inv_pred_gain;
	pub mod LP_variable_cutoff;
	pub mod NLSF2A;
	pub mod NLSF_VQ;
	pub mod NLSF_VQ_weights_laroia;
	pub mod NLSF_decode;
	pub mod NLSF_del_dec_quant;
	pub mod NLSF_encode;
	pub mod NLSF_stabilize;
	pub mod NLSF_unpack;
	pub mod NSQ;
	pub mod NSQ_del_dec;
	pub mod VAD;
	pub mod VQ_WMat_EC;
	pub mod ana_filt_bank_1;
	pub mod biquad_alt;
	pub mod bwexpander;
	pub mod bwexpander_32;
	pub mod check_control_input;
	pub mod code_signs;
	pub mod control_SNR;
	pub mod control_audio_bandwidth;
	pub mod control_codec;
	pub mod enc_API;
	pub mod encode_indices;
	pub mod encode_pulses;
	pub mod float {
		pub mod LPC_analysis_filter_FLP;
		pub mod LTP_analysis_filter_FLP;
		pub mod LTP_scale_ctrl_FLP;
		pub mod apply_sine_window_FLP;
		pub mod autocorrelation_FLP;
		pub mod burg_modified_FLP;
		pub mod bwexpander_FLP;
		pub mod corrMatrix_FLP;
		pub mod encode_frame_FLP;
		pub mod energy_FLP;
		pub mod find_LPC_FLP;
		pub mod find_LTP_FLP;
		pub mod find_pitch_lags_FLP;
		pub mod find_pred_coefs_FLP;
		pub mod inner_product_FLP;
		pub mod k2a_FLP;
		pub mod noise_shape_analysis_FLP;
		pub mod pitch_analysis_core_FLP;
		pub mod process_gains_FLP;
		pub mod residual_energy_FLP;
		pub mod scale_copy_vector_FLP;
		pub mod scale_vector_FLP;
		pub mod schur_FLP;
		pub mod sort_FLP;
		pub mod structs_FLP;
		pub mod warped_autocorrelation_FLP;
		pub mod wrappers_FLP;
	} // mod float
	pub mod gain_quant;
	pub mod init_encoder;
	pub mod inner_prod_aligned;
	pub mod interpolate;
	pub mod lin2log;
	pub mod log2lin;
	pub mod pitch_est_tables;
	pub mod process_NLSFs;
	pub mod quant_LTP_gains;
	pub mod resampler;
	pub mod shell_coder;
	pub mod sigm_Q15;
	pub mod sort;
	pub mod stereo_LR_to_MS;
	pub mod stereo_MS_to_LR;
	pub mod stereo_encode_pred;
	pub mod stereo_find_predictor;
	pub mod stereo_quant_pred;
	pub mod sum_sqr_shift;
	pub mod table_LSF_cos;
	pub mod tables_LTP;
	pub mod tables_NLSF_CB_NB_MB;
	pub mod tables_NLSF_CB_WB;
	pub mod tables_gain;
	pub mod tables_other;
	pub mod tables_pitch_lag;
	pub mod tables_pulses_per_block;
	// stuff for structs that do not have a clear home, named after the header files
	pub mod Inlines;
	pub mod SigProc_FIX;
	pub mod define;
	pub mod macros;
	pub mod structs;

	pub mod mathops;
} // mod silk

#[allow(warnings, clippy::all, reason = "transpiled C, kept as upstream wrote it")]
mod src {
	pub mod analysis;
	pub mod mapping_matrix;
	pub mod mlp;
	pub mod mlp_data;
	pub mod opus;
	pub mod opus_encoder;
	pub mod opus_multistream;
	pub mod opus_multistream_encoder;
	pub mod opus_projection_encoder;
	pub mod repacketizer;
	// stuff for structs that do not have a clear home, named after the header files
	pub mod opus_defines;
	pub mod opus_private;
} // mod src

// The transpiled C reaches its own API through the crate root, where upstream
// exported it; kept there, but private.
pub(crate) use crate::celt::celt_encoder::{opus_custom_encoder_ctl, opus_custom_encoder_ctl_impl};
pub(crate) use crate::celt::modes::OpusCustomMode;
pub(crate) use crate::src::opus::{opus_packet_get_nb_frames, opus_packet_get_samples_per_frame};
pub(crate) use crate::src::opus_encoder::{
	opus_encoder_ctl, opus_encoder_ctl_impl, opus_encoder_get_size, opus_encoder_init, OpusEncoder,
};
pub(crate) use crate::src::opus_multistream_encoder::{
	opus_multistream_encoder_get_size, opus_multistream_encoder_init, OpusMSEncoder,
};
pub(crate) use crate::src::repacketizer::{
	opus_packet_pad, opus_repacketizer_cat, opus_repacketizer_get_nb_frames, opus_repacketizer_init,
	opus_repacketizer_out_range_impl, OpusRepacketizer,
};
pub(crate) use crate::varargs::varargs;
