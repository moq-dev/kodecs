//! The SILK encoder, ported from libopus 1.6.1's non-ML float encode path: silk/enc_API.c,
//! init_encoder.c, and silk/float's encoder state.
//! Copyright (c) 2006-2011 Skype Limited.

mod analysis;
mod control;
mod dsp;
mod filters;
mod frame;
mod gain;
mod indices;
mod ltp;
mod nlsf;
mod nsq;
mod pitch;
mod pulses;
mod stereo;
mod vad;

use super::channel::{Indices, SignalType};
use super::resampler::Resampler;
use super::range;
use super::{LTP_ORDER, MAX_FRAMES_PER_PACKET, MAX_FRAME_LENGTH, MAX_LPC_ORDER, MAX_NB_SUBFR};

/// The highest noise shaping filter order.
const MAX_SHAPE_LPC_ORDER: usize = 24;
/// The most delayed-decision states the noise shaping quantizer keeps.
const MAX_DEL_DEC_STATES: usize = 4;
/// Look-ahead for noise shape analysis.
const LA_SHAPE_MS: usize = 5;
const LA_SHAPE_MAX: usize = LA_SHAPE_MS * 16;
/// Look-ahead for pitch analysis.
const LA_PITCH_MS: usize = 2;
const LA_PITCH_MAX: usize = LA_PITCH_MS * 16;
/// The highest whitening filter order in pitch analysis.
const MAX_FIND_PITCH_LPC_ORDER: usize = 16;
const FIND_PITCH_LPC_WIN_MS: usize = 20 + (LA_PITCH_MS << 1);
const FIND_PITCH_LPC_WIN_MS_2_SF: usize = 10 + (LA_PITCH_MS << 1);
const FIND_PITCH_LPC_WIN_MAX: usize = FIND_PITCH_LPC_WIN_MS * 16;
/// The longest noise shaping analysis window: 15 ms at 16 kHz.
const SHAPE_LPC_WIN_MAX: usize = 15 * 16;
/// The voice activity detector's bands.
const VAD_N_BANDS: usize = 4;
const N_LEVELS_QGAIN: i32 = 64;
/// 20 ms of input history, the frame, and the shaping look-ahead.
const X_BUF_LENGTH: usize = 2 * MAX_FRAME_LENGTH + LA_SHAPE_MAX;

/// How a frame's parameters depend on the previous frame's, as `condCoding`.
use super::channel::Coding;

/// Parameters [`control`] derives from the rate, packet size, and complexity.
#[derive(Clone, Copy, Debug, Default)]
struct Config {
	/// The internal rate in kHz: 8, 12, or 16, or 0 before the first configuration.
	pub fs_khz: usize,
	/// 5 ms subframes per frame: 2 or 4.
	pub nb_subfr: usize,
	pub frame_length: usize,
	pub subfr_length: usize,
	pub ltp_mem_length: usize,
	pub la_pitch: usize,
	pub la_shape: usize,
	pub shape_win_length: usize,
	pub pitch_lpc_win_length: usize,
	pub max_pitch_lag: usize,
	pub predict_lpc_order: usize,
	pub shaping_lpc_order: usize,
	/// 0 to 2, `SILK_PE_MIN_COMPLEX` to `SILK_PE_MAX_COMPLEX`.
	pub pitch_estimation_complexity: usize,
	pub pitch_estimation_lpc_order: usize,
	pub pitch_estimation_threshold_q16: i32,
	pub n_states_delayed_decision: usize,
	pub use_interpolated_nlsfs: bool,
	pub nlsf_msvq_survivors: usize,
	pub warping_q16: i32,
	/// 0 to 10.
	pub complexity: i32,
	/// 10, 20, 40, or 60.
	pub packet_size_ms: i32,
	/// 1 to 3.
	pub n_frames_per_packet: usize,
}

impl Config {
	/// The NLSF codebook for the internal rate.
	pub fn codebook(&self) -> &'static super::nlsf::Codebook {
		if self.fs_khz == 16 {
			&super::nlsf::WB
		} else {
			&super::nlsf::NB_MB
		}
	}

	/// `pitch_lag_low_bits_iCDF`.
	pub fn pitch_lag_low_bits_icdf(&self) -> &'static [u8] {
		use super::tables::{UNIFORM4_ICDF, UNIFORM6_ICDF, UNIFORM8_ICDF};
		match self.fs_khz {
			16 => &UNIFORM8_ICDF,
			12 => &UNIFORM6_ICDF,
			_ => &UNIFORM4_ICDF,
		}
	}

	/// `pitch_contour_iCDF`.
	pub fn pitch_contour_icdf(&self) -> &'static [u8] {
		use super::tables::{
			PITCH_CONTOUR_10_MS_ICDF, PITCH_CONTOUR_10_MS_NB_ICDF, PITCH_CONTOUR_ICDF, PITCH_CONTOUR_NB_ICDF,
		};
		match (self.fs_khz == 8, self.nb_subfr == MAX_NB_SUBFR) {
			(true, true) => &PITCH_CONTOUR_NB_ICDF,
			(true, false) => &PITCH_CONTOUR_10_MS_NB_ICDF,
			(false, true) => &PITCH_CONTOUR_ICDF,
			(false, false) => &PITCH_CONTOUR_10_MS_ICDF,
		}
	}
}

/// The previous frame's signal type and lag index, for conditional entropy coding.
#[derive(Clone, Copy, Debug, Default)]
struct EcPrev {
	pub signal_type: SignalType,
	pub lag_index: i16,
}

/// `silk_encoder_control_FLP`: one frame's analysis results.
#[derive(Clone, Copy, Debug)]
struct FrameControl {
	pub gains: [f32; MAX_NB_SUBFR],
	/// Interpolated coefficients for the first half, then the frame's own.
	pub pred_coef: [[f32; MAX_LPC_ORDER]; 2],
	pub ltp_coef: [f32; LTP_ORDER * MAX_NB_SUBFR],
	pub ltp_scale: f32,
	pub pitch_l: [i32; MAX_NB_SUBFR],
	pub ar: [f32; MAX_NB_SUBFR * MAX_SHAPE_LPC_ORDER],
	pub lf_ma_shp: [f32; MAX_NB_SUBFR],
	pub lf_ar_shp: [f32; MAX_NB_SUBFR],
	pub tilt: [f32; MAX_NB_SUBFR],
	pub harm_shape_gain: [f32; MAX_NB_SUBFR],
	pub lambda: f32,
	pub input_quality: f32,
	pub coding_quality: f32,
	pub pred_gain: f32,
	pub ltp_pred_cod_gain: f32,
	pub res_nrg: [f32; MAX_NB_SUBFR],
	pub gains_unq_q16: [i32; MAX_NB_SUBFR],
	pub last_gain_index_prev: i8,
}

impl FrameControl {
	/// An all-zero control, as C leaves it before analysis fills it.
	pub fn new() -> Self {
		Self {
			gains: [0.0; MAX_NB_SUBFR],
			pred_coef: [[0.0; MAX_LPC_ORDER]; 2],
			ltp_coef: [0.0; LTP_ORDER * MAX_NB_SUBFR],
			ltp_scale: 0.0,
			pitch_l: [0; MAX_NB_SUBFR],
			ar: [0.0; MAX_NB_SUBFR * MAX_SHAPE_LPC_ORDER],
			lf_ma_shp: [0.0; MAX_NB_SUBFR],
			lf_ar_shp: [0.0; MAX_NB_SUBFR],
			tilt: [0.0; MAX_NB_SUBFR],
			harm_shape_gain: [0.0; MAX_NB_SUBFR],
			lambda: 0.0,
			input_quality: 0.0,
			coding_quality: 0.0,
			pred_gain: 0.0,
			ltp_pred_cod_gain: 0.0,
			res_nrg: [0.0; MAX_NB_SUBFR],
			gains_unq_q16: [0; MAX_NB_SUBFR],
			last_gain_index_prev: 0,
		}
	}
}

/// `silk_shape_state_FLP`.
#[derive(Clone, Copy, Debug, Default)]
struct ShapeState {
	pub last_gain_index: i8,
	pub harm_shape_gain_smth: f32,
	pub tilt_smth: f32,
}

/// One channel's encoder state: `silk_encoder_state_FLP`.
#[derive(Clone, Debug)]
struct Channel {
	pub config: Config,
	pub in_hp_state: [i32; 2],
	pub variable_hp_smth1_q15: i32,
	pub variable_hp_smth2_q15: i32,
	pub lp: filters::LpState,
	pub vad: vad::State,
	pub nsq: nsq::State,
	pub prev_nlsfq_q15: [i16; MAX_LPC_ORDER],
	pub speech_activity_q8: i32,
	pub allow_bandwidth_switch: bool,
	pub lbrr_prev_last_gain_index: i8,
	pub prev_signal_type: SignalType,
	pub prev_lag: i32,
	pub api_fs_hz: i32,
	pub prev_api_fs_hz: i32,
	pub max_internal_fs_hz: i32,
	pub min_internal_fs_hz: i32,
	pub desired_internal_fs_hz: i32,
	pub target_rate_bps: i32,
	pub packet_loss_perc: i32,
	pub frame_counter: i32,
	pub sum_log_gain_q7: i32,
	pub first_frame_after_reset: bool,
	pub controlled_since_last_payload: bool,
	pub use_cbr: bool,
	pub prefill: bool,
	pub input_quality_bands_q15: [i32; VAD_N_BANDS],
	pub input_tilt_q15: i32,
	pub snr_db_q7: i32,
	pub vad_flags: [bool; MAX_FRAMES_PER_PACKET],
	pub lbrr_flag: bool,
	pub lbrr_flags: [bool; MAX_FRAMES_PER_PACKET],
	pub indices: Indices,
	pub pulses: [i8; MAX_FRAME_LENGTH],
	/// The resampled input, after two samples of history.
	pub input_buf: [i16; MAX_FRAME_LENGTH + 2],
	pub input_buf_ix: usize,
	pub n_frames_encoded: usize,
	pub n_channels_api: usize,
	pub n_channels_internal: usize,
	pub channel_nb: usize,
	pub frames_since_onset: i32,
	pub ec_prev: EcPrev,
	/// From the API rate to the internal rate, once configured.
	pub resampler: Option<Resampler>,
	pub use_dtx: bool,
	pub in_dtx: bool,
	pub no_speech_counter: i32,
	pub use_in_band_fec: bool,
	pub lbrr_enabled: bool,
	pub lbrr_gain_increases: i32,
	pub indices_lbrr: [Indices; MAX_FRAMES_PER_PACKET],
	pub pulses_lbrr: [[i8; MAX_FRAME_LENGTH]; MAX_FRAMES_PER_PACKET],
	pub shape: ShapeState,
	/// Input history, the frame, and look-ahead, for pitch and noise shape analysis.
	pub x_buf: [f32; X_BUF_LENGTH],
	/// The pitch estimator's normalized correlation.
	pub ltp_corr: f32,
}

impl Channel {
	/// `silk_init_encoder`: a channel that has encoded nothing yet.
	pub fn new() -> Self {
		todo!("silk_init_encoder")
	}
}

/// `silk_EncControlStruct`, without DRED: how the Opus layer drives the encoder.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Control {
	/// Input channels, 1 or 2.
	pub api_channels: usize,
	/// Coded channels, 1 or 2.
	pub internal_channels: usize,
	/// The input rate in Hz.
	pub api_sample_rate: i32,
	pub max_internal_sample_rate: i32,
	pub min_internal_sample_rate: i32,
	pub desired_internal_sample_rate: i32,
	/// 10, 20, 40, or 60.
	pub payload_size_ms: i32,
	pub bit_rate: i32,
	pub packet_loss_percentage: i32,
	/// 0 to 10.
	pub complexity: i32,
	pub use_in_band_fec: bool,
	/// Whether this packet codes in-band FEC.
	pub lbrr_coded: bool,
	pub use_dtx: bool,
	pub use_cbr: bool,
	/// The most bits a packet may use.
	pub max_bits: i32,
	/// Smoothly downmix to mono, before a stereo to mono switch.
	pub to_mono: bool,
	/// Whether the Opus encoder lets SILK switch bandwidth.
	pub opus_can_switch: bool,
	/// Code frames as independently as possible.
	pub reduced_dependency: bool,
	/// Output: the internal rate in Hz.
	pub internal_sample_rate: i32,
	/// Output: bandwidth switching is allowed, at low voice activity.
	pub allow_bandwidth_switch: bool,
	/// Output: wideband without the variable low-pass filter.
	pub in_wb_mode_without_variable_lp: bool,
	/// Output.
	pub stereo_width_q14: i32,
	/// Output: ready to switch bandwidth.
	pub switch_ready: bool,
	/// Output: the last frame's signal type.
	pub signal_type: SignalType,
	/// Output: the last frame's quantization offset.
	pub offset: i32,
}

/// How [`Encoder::encode`] treats its input, as `prefillFlag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prefill {
	/// Encode normally.
	None,
	/// Reset, then only fill the buffers with 10 ms of input.
	Reset,
	/// As [`Prefill::Reset`], keeping the variable low-pass filter's state.
	KeepLowPass,
}

/// A SILK encoder for up to two channels: `silk_encoder`.
#[derive(Clone, Debug)]
pub(crate) struct Encoder {
	stereo: stereo::State,
	n_bits_used_lbrr: i32,
	n_bits_exceeded: i32,
	n_channels_api: usize,
	n_channels_internal: usize,
	n_prev_channels_internal: usize,
	time_since_switch_allowed_ms: i32,
	allow_bandwidth_switch: bool,
	prev_decode_only_middle: bool,
	channels: [Channel; 2],
}
