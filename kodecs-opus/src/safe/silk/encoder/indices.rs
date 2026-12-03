//! Side information encoding, from silk/encode_indices.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::{Indices, SignalType};
use super::super::tables::{
	DELTA_GAIN_ICDF, GAIN_ICDF, LTP_GAIN_ICDF_0, LTP_GAIN_ICDF_1, LTP_GAIN_ICDF_2, LTP_PER_INDEX_ICDF, LTP_SCALE_ICDF,
	NLSF_EXT_ICDF, NLSF_INTERPOLATION_FACTOR_ICDF, PITCH_DELTA_ICDF, PITCH_LAG_ICDF, TYPE_OFFSET_NO_VAD_ICDF,
	TYPE_OFFSET_VAD_ICDF, UNIFORM4_ICDF, UNIFORM8_ICDF,
};
use super::super::MAX_NB_SUBFR;
use super::{range, Coding, Config, EcPrev};

use super::super::nlsf::QUANT_MAX_AMPLITUDE as NLSF_QUANT_MAX_AMPLITUDE;

/// An index C keeps signed but codes as a symbol.
fn symbol(index: impl Into<i32>) -> usize {
	usize::try_from(index.into()).expect("coded indices are nonnegative")
}

/// `silk_encode_indices`: encode a frame's (or a redundant frame's) side information,
/// conditioned on and updating `prev`.
pub(super) fn encode(
	range: &mut range::Encoder<'_>,
	indices: &Indices,
	config: &Config,
	prev: &mut EcPrev,
	coding: Coding,
) {
	// Signal type and quantizer offset. Redundant frames are never inactive, so the type alone
	// picks the table C picks with its `encode_LBRR` flag.
	let type_offset = 2 * indices.signal_type as usize + indices.quant_offset_type;
	debug_assert!(type_offset < 6);
	if type_offset >= 2 {
		range.icdf(type_offset - 2, &TYPE_OFFSET_VAD_ICDF, 8);
	} else {
		range.icdf(type_offset, &TYPE_OFFSET_NO_VAD_ICDF, 8);
	}

	// Gains: the first conditionally or in two stages (the 3 bits above the 3 low bits), the
	// rest as deltas.
	let gain0 = symbol(indices.gains[0]);
	if coding == Coding::Conditional {
		range.icdf(gain0, &DELTA_GAIN_ICDF, 8);
	} else {
		range.icdf(gain0 >> 3, &GAIN_ICDF[indices.signal_type as usize], 8);
		range.icdf(gain0 & 7, &UNIFORM8_ICDF, 8);
	}
	for &gain in &indices.gains[1..config.nb_subfr] {
		range.icdf(symbol(gain), &DELTA_GAIN_ICDF, 8);
	}

	// NLSFs, each residual escaping past the amplitude the codebook covers.
	let codebook = config.codebook();
	let first = symbol(indices.nlsf[0]);
	range.icdf(
		first,
		&codebook.cb1_icdf[indices.signal_type.voiced_index() * codebook.vectors..],
		8,
	);
	let (ec_ix, _) = codebook.unpack(first);
	debug_assert_eq!(codebook.order, config.predict_lpc_order);
	for (&ec, &index) in ec_ix[..codebook.order].iter().zip(&indices.nlsf[1..]) {
		let index = i32::from(index);
		let ec_icdf = &codebook.ec_icdf[ec..];
		if index >= NLSF_QUANT_MAX_AMPLITUDE {
			range.icdf(symbol(2 * NLSF_QUANT_MAX_AMPLITUDE), ec_icdf, 8);
			range.icdf(symbol(index - NLSF_QUANT_MAX_AMPLITUDE), &NLSF_EXT_ICDF, 8);
		} else if index <= -NLSF_QUANT_MAX_AMPLITUDE {
			range.icdf(0, ec_icdf, 8);
			range.icdf(symbol(-index - NLSF_QUANT_MAX_AMPLITUDE), &NLSF_EXT_ICDF, 8);
		} else {
			range.icdf(symbol(index + NLSF_QUANT_MAX_AMPLITUDE), ec_icdf, 8);
		}
	}
	if config.nb_subfr == MAX_NB_SUBFR {
		range.icdf(symbol(indices.nlsf_interp_q2), &NLSF_INTERPOLATION_FACTOR_ICDF, 8);
	}

	if indices.signal_type == SignalType::Voiced {
		// Pitch lag, as a delta from the previous frame's when it is close enough.
		let mut encode_absolute = true;
		if coding == Coding::Conditional && prev.signal_type == SignalType::Voiced {
			let mut delta = i32::from(indices.lag) - i32::from(prev.lag_index);
			if !(-8..=11).contains(&delta) {
				delta = 0;
			} else {
				delta += 9;
				encode_absolute = false;
			}
			range.icdf(symbol(delta), &PITCH_DELTA_ICDF, 8);
		}
		if encode_absolute {
			let half_khz = (config.fs_khz >> 1) as i32;
			let lag = i32::from(indices.lag);
			let high_bits = lag / half_khz;
			let low_bits = lag - high_bits * half_khz;
			range.icdf(symbol(high_bits), &PITCH_LAG_ICDF, 8);
			range.icdf(symbol(low_bits), config.pitch_lag_low_bits_icdf(), 8);
		}
		prev.lag_index = indices.lag;

		range.icdf(symbol(indices.contour), config.pitch_contour_icdf(), 8);

		// LTP gains.
		range.icdf(indices.per_index, &LTP_PER_INDEX_ICDF, 8);
		let gain_icdf: &[u8] = match indices.per_index {
			0 => &LTP_GAIN_ICDF_0,
			1 => &LTP_GAIN_ICDF_1,
			_ => &LTP_GAIN_ICDF_2,
		};
		for &ltp in &indices.ltp[..config.nb_subfr] {
			range.icdf(symbol(ltp), gain_icdf, 8);
		}

		if coding == Coding::Independent {
			range.icdf(indices.ltp_scale, &LTP_SCALE_ICDF, 8);
		}
		debug_assert!(coding == Coding::Independent || indices.ltp_scale == 0);
	}

	prev.signal_type = indices.signal_type;

	range.icdf(symbol(indices.seed), &UNIFORM4_ICDF, 8);
}

#[cfg(test)]
mod tests {
	use super::super::super::channel::Channel;
	use super::super::super::Rate;
	use super::*;

	/// A deterministic pseudorandom sequence, so failures reproduce.
	fn lcg(seed: &mut u32) -> u32 {
		*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		*seed >> 8
	}

	/// A uniformly random index below `n`.
	fn below(seed: &mut u32, n: usize) -> usize {
		lcg(seed) as usize % n
	}

	/// Random indices valid for `config` and `coding`, near `prev_lag` half the time.
	fn random_indices(seed: &mut u32, config: &Config, coding: Coding, prev_lag: i16) -> Indices {
		let mut indices = Indices {
			signal_type: [SignalType::Inactive, SignalType::Unvoiced, SignalType::Voiced][below(seed, 3)],
			quant_offset_type: below(seed, 2),
			..Indices::default()
		};
		indices.gains[0] = if coding == Coding::Conditional {
			below(seed, 41)
		} else {
			below(seed, 64)
		} as i8;
		for gain in &mut indices.gains[1..config.nb_subfr] {
			*gain = below(seed, 41) as i8;
		}
		indices.nlsf[0] = below(seed, 32) as i8;
		for nlsf in &mut indices.nlsf[1..=config.predict_lpc_order] {
			// Mostly small residuals, sometimes the escaped extremes.
			*nlsf = if below(seed, 4) == 0 {
				below(seed, 21) as i8 - 10
			} else {
				below(seed, 7) as i8 - 3
			};
		}
		indices.nlsf_interp_q2 = if config.nb_subfr == MAX_NB_SUBFR {
			below(seed, 5) as i8
		} else {
			4
		};
		if indices.signal_type == SignalType::Voiced {
			let max_lag = 16 * config.fs_khz as i16;
			indices.lag = if below(seed, 2) == 0 {
				(prev_lag + below(seed, 24) as i16 - 10).clamp(0, max_lag - 1)
			} else {
				below(seed, max_lag as usize) as i16
			};
			indices.contour = below(seed, config.pitch_contour_icdf().len()) as i8;
			indices.per_index = below(seed, 3);
			for ltp in &mut indices.ltp[..config.nb_subfr] {
				*ltp = below(seed, 8 << indices.per_index) as i8;
			}
			if coding == Coding::Independent {
				indices.ltp_scale = below(seed, 3);
			}
		}
		indices.seed = below(seed, 4) as i8;
		indices
	}

	#[test]
	fn decoding_recovers_every_index() {
		let mut seed = 3;
		for (rate, fs_khz, order) in [(Rate::Khz8, 8, 10), (Rate::Khz12, 12, 10), (Rate::Khz16, 16, 16)] {
			for nb_subfr in [2, MAX_NB_SUBFR] {
				let config = Config {
					fs_khz,
					nb_subfr,
					predict_lpc_order: order,
					..Config::default()
				};
				let codings = [
					Coding::Independent,
					Coding::Conditional,
					Coding::IndependentNoLtpScaling,
				];
				let frames: Vec<(Coding, Indices)> = {
					let mut prev_lag = 0;
					(0..300)
						.map(|i| {
							let coding = if i == 0 {
								Coding::Independent
							} else {
								codings[below(&mut seed, 3)]
							};
							let indices = random_indices(&mut seed, &config, coding, prev_lag);
							if indices.signal_type == SignalType::Voiced {
								prev_lag = indices.lag;
							}
							(coding, indices)
						})
						.collect()
				};

				let mut buf = vec![0u8; 16_000];
				let mut encoder = range::Encoder::new(&mut buf);
				let mut prev = EcPrev::default();
				for (coding, indices) in &frames {
					encode(&mut encoder, indices, &config, &mut prev, *coding);
				}
				let bytes = encoder.finish().expect("the buffer fits every frame");

				let mut decoder = range::Decoder::new(bytes);
				let mut channel = Channel::new();
				channel.nb_subfr = nb_subfr;
				channel.set_rate(rate, 48_000);
				for (i, (coding, want)) in frames.iter().enumerate() {
					channel.vad_flags[0] = want.signal_type != SignalType::Inactive;
					channel.decode_indices(&mut decoder, 0, false, *coding);
					let got = &channel.indices;
					let context = format!("frame {i} at {fs_khz} kHz, {nb_subfr} subframes, {coding:?}");
					assert_eq!(got.signal_type, want.signal_type, "{context}");
					assert_eq!(got.quant_offset_type, want.quant_offset_type, "{context}");
					assert_eq!(got.gains[..nb_subfr], want.gains[..nb_subfr], "{context}");
					assert_eq!(got.nlsf[..=order], want.nlsf[..=order], "{context}");
					assert_eq!(got.nlsf_interp_q2, want.nlsf_interp_q2, "{context}");
					if want.signal_type == SignalType::Voiced {
						assert_eq!(got.lag, want.lag, "{context}");
						assert_eq!(got.contour, want.contour, "{context}");
						assert_eq!(got.per_index, want.per_index, "{context}");
						assert_eq!(got.ltp[..nb_subfr], want.ltp[..nb_subfr], "{context}");
						assert_eq!(got.ltp_scale, want.ltp_scale, "{context}");
					}
					assert_eq!(got.seed, want.seed, "{context}");
				}
			}
		}
	}

	#[test]
	fn redundant_frames_use_the_voice_activity_table() {
		// A redundant frame is decoded as if voice active, whatever the frame's own VAD flag.
		let config = Config {
			fs_khz: 16,
			nb_subfr: MAX_NB_SUBFR,
			predict_lpc_order: 16,
			..Config::default()
		};
		let indices = Indices {
			signal_type: SignalType::Unvoiced,
			quant_offset_type: 1,
			nlsf_interp_q2: 4,
			..Indices::default()
		};
		let mut buf = [0u8; 100];
		let mut encoder = range::Encoder::new(&mut buf);
		encode(
			&mut encoder,
			&indices,
			&config,
			&mut EcPrev::default(),
			Coding::Independent,
		);
		let bytes = encoder.finish().expect("the buffer fits a frame");

		let mut decoder = range::Decoder::new(bytes);
		let mut channel = Channel::new();
		channel.nb_subfr = MAX_NB_SUBFR;
		channel.set_rate(Rate::Khz16, 48_000);
		channel.vad_flags[0] = false;
		channel.decode_indices(&mut decoder, 0, true, Coding::Independent);
		assert_eq!(channel.indices.signal_type, SignalType::Unvoiced);
		assert_eq!(channel.indices.quant_offset_type, 1);
	}
}
