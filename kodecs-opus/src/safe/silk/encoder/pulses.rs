//! Excitation pulse encoding, from silk/encode_pulses.c, shell_coder.c, and code_signs.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::SignalType;
use super::super::tables::{
	LSB_ICDF, PULSES_PER_BLOCK_ICDF, RATE_LEVELS_ICDF, SHELL_CODE_TABLE0, SHELL_CODE_TABLE1, SHELL_CODE_TABLE2,
	SHELL_CODE_TABLE3, SHELL_CODE_TABLE_OFFSETS, SIGN_ICDF,
};
use super::super::MAX_FRAME_LENGTH;
use super::range;

const SHELL_CODEC_FRAME_LENGTH: usize = 16;
const MAX_NB_SHELL_BLOCKS: usize = MAX_FRAME_LENGTH / SHELL_CODEC_FRAME_LENGTH;
const N_RATE_LEVELS: usize = 10;
const SILK_MAX_PULSES: usize = 16;

/// `silk_max_pulses_table`: the most pulses each level of the shell tree codes.
const MAX_PULSES_TABLE: [i32; 4] = [8, 10, 12, 16];

/// `silk_pulses_per_block_BITS_Q5`: the cost of each block pulse count, per rate level.
const PULSES_PER_BLOCK_BITS_Q5: [[u8; SILK_MAX_PULSES + 2]; N_RATE_LEVELS - 1] = [
	[
		31, 57, 107, 160, 205, 205, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
	],
	[
		69, 47, 67, 111, 166, 205, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
	],
	[
		82, 74, 79, 95, 109, 128, 145, 160, 173, 205, 205, 205, 224, 255, 255, 224, 255, 224,
	],
	[
		125, 74, 59, 69, 97, 141, 182, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
	],
	[
		173, 115, 85, 73, 76, 92, 115, 145, 173, 205, 224, 224, 255, 255, 255, 255, 255, 255,
	],
	[
		166, 134, 113, 102, 101, 102, 107, 118, 125, 138, 145, 155, 166, 182, 192, 192, 205, 150,
	],
	[
		224, 182, 134, 101, 83, 79, 85, 97, 120, 145, 173, 205, 224, 255, 255, 255, 255, 255,
	],
	[
		255, 224, 192, 150, 120, 101, 92, 89, 93, 102, 118, 134, 160, 182, 192, 224, 224, 224,
	],
	[
		255, 224, 224, 182, 155, 134, 118, 109, 104, 102, 106, 111, 118, 131, 145, 160, 173, 131,
	],
];

/// `silk_rate_levels_BITS_Q5`: the cost of each rate level, unvoiced then voiced.
const RATE_LEVELS_BITS_Q5: [[u8; N_RATE_LEVELS - 1]; 2] = [
	[131, 74, 141, 79, 80, 138, 95, 104, 134],
	[95, 99, 91, 125, 93, 76, 123, 115, 123],
];

/// `silk_encode_pulses`: encode `frame_length` pulses, zero-padding `pulses` to whole shell
/// blocks as C does.
pub(super) fn encode(
	range: &mut range::Encoder<'_>,
	signal_type: SignalType,
	quant_offset_type: usize,
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	frame_length: usize,
) {
	// The number of shell blocks; 10 ms at 12 kHz is 7.5, rounded up.
	let mut iter = frame_length / SHELL_CODEC_FRAME_LENGTH;
	if iter * SHELL_CODEC_FRAME_LENGTH < frame_length {
		assert_eq!(frame_length, 12 * 10, "only 10 ms at 12 kHz leaves a partial block");
		iter += 1;
		pulses[frame_length..frame_length + SHELL_CODEC_FRAME_LENGTH].fill(0);
	}

	let mut abs_pulses = [0i32; MAX_FRAME_LENGTH];
	for (abs, &pulse) in abs_pulses
		.iter_mut()
		.zip(pulses.iter())
		.take(iter * SHELL_CODEC_FRAME_LENGTH)
	{
		*abs = i32::from(pulse).abs();
	}

	// The pulse count of each block, halving its amplitudes until every level of the tree fits.
	let mut sum_pulses = [0i32; MAX_NB_SHELL_BLOCKS];
	let mut n_rshifts = [0i32; MAX_NB_SHELL_BLOCKS];
	let blocks = abs_pulses.as_chunks_mut::<SHELL_CODEC_FRAME_LENGTH>().0;
	for ((block, sum), rshifts) in blocks.iter_mut().zip(&mut sum_pulses).zip(&mut n_rshifts).take(iter) {
		loop {
			match combine_and_check(block) {
				Some(total) => {
					*sum = total;
					break;
				}
				None => {
					*rshifts += 1;
					for abs in block.iter_mut() {
						*abs >>= 1;
					}
				}
			}
		}
	}

	// The rate level that codes the block counts in the fewest bits.
	let voiced = signal_type.voiced_index();
	let mut min_sum_bits_q5 = i32::MAX;
	let mut rate_level = 0;
	for (k, n_bits) in PULSES_PER_BLOCK_BITS_Q5.iter().enumerate() {
		let mut sum_bits_q5 = i32::from(RATE_LEVELS_BITS_Q5[voiced][k]);
		for (&sum, &rshifts) in sum_pulses.iter().zip(&n_rshifts).take(iter) {
			sum_bits_q5 += i32::from(if rshifts > 0 {
				n_bits[SILK_MAX_PULSES + 1]
			} else {
				n_bits[sum as usize]
			});
		}
		if sum_bits_q5 < min_sum_bits_q5 {
			min_sum_bits_q5 = sum_bits_q5;
			rate_level = k;
		}
	}
	range.icdf(rate_level, &RATE_LEVELS_ICDF[voiced], 8);

	// The block counts, each shift escaped with the count SILK_MAX_PULSES + 1.
	for (&sum, &rshifts) in sum_pulses.iter().zip(&n_rshifts).take(iter) {
		let sum = sum as usize;
		if rshifts == 0 {
			range.icdf(sum, &PULSES_PER_BLOCK_ICDF[rate_level], 8);
		} else {
			range.icdf(SILK_MAX_PULSES + 1, &PULSES_PER_BLOCK_ICDF[rate_level], 8);
			for _ in 0..rshifts - 1 {
				range.icdf(SILK_MAX_PULSES + 1, &PULSES_PER_BLOCK_ICDF[N_RATE_LEVELS - 1], 8);
			}
			range.icdf(sum, &PULSES_PER_BLOCK_ICDF[N_RATE_LEVELS - 1], 8);
		}
	}

	for (block, &sum) in blocks.iter().zip(&sum_pulses).take(iter) {
		if sum > 0 {
			shell_encoder(range, block);
		}
	}

	// The low bits the shifts dropped, most significant first.
	for (block, &rshifts) in pulses
		.as_chunks::<SHELL_CODEC_FRAME_LENGTH>()
		.0
		.iter()
		.zip(&n_rshifts)
		.take(iter)
	{
		if rshifts == 0 {
			continue;
		}
		for &pulse in block {
			// C narrows the magnitude back to 8 bits, so -128 stays negative.
			let abs_q = i32::from(i32::from(pulse).abs() as i8);
			for j in (1..rshifts).rev() {
				range.icdf(((abs_q >> j) & 1) as usize, &LSB_ICDF, 8);
			}
			range.icdf((abs_q & 1) as usize, &LSB_ICDF, 8);
		}
	}

	encode_signs(range, pulses, frame_length, signal_type, quant_offset_type, &sum_pulses);
}

/// `combine_and_check`, for each level of the shell tree: the block's pulse count, or `None` if
/// any level exceeds [`MAX_PULSES_TABLE`].
fn combine_and_check(block: &[i32; SHELL_CODEC_FRAME_LENGTH]) -> Option<i32> {
	let mut comb = *block;
	let mut len = SHELL_CODEC_FRAME_LENGTH;
	for &max in &MAX_PULSES_TABLE {
		len /= 2;
		for k in 0..len {
			let sum = comb[2 * k] + comb[2 * k + 1];
			if sum > max {
				return None;
			}
			comb[k] = sum;
		}
	}
	Some(comb[0])
}

/// `encode_split`: code how a parent's `p` pulses split, as the first child's `p_child1`.
fn encode_split(range: &mut range::Encoder<'_>, p_child1: i32, p: i32, shell_table: &[u8]) {
	if p > 0 {
		let offset = usize::from(SHELL_CODE_TABLE_OFFSETS[p as usize]);
		range.icdf(p_child1 as usize, &shell_table[offset..], 8);
	}
}

/// `silk_shell_encoder`: encode one block of 16 nonnegative pulse amplitudes as a binary tree.
fn shell_encoder(range: &mut range::Encoder<'_>, pulses0: &[i32; SHELL_CODEC_FRAME_LENGTH]) {
	let pulses1: [i32; 8] = std::array::from_fn(|k| pulses0[2 * k] + pulses0[2 * k + 1]);
	let pulses2: [i32; 4] = std::array::from_fn(|k| pulses1[2 * k] + pulses1[2 * k + 1]);
	let pulses3: [i32; 2] = std::array::from_fn(|k| pulses2[2 * k] + pulses2[2 * k + 1]);
	let pulses4 = pulses3[0] + pulses3[1];

	encode_split(range, pulses3[0], pulses4, &SHELL_CODE_TABLE3);

	encode_split(range, pulses2[0], pulses3[0], &SHELL_CODE_TABLE2);

	encode_split(range, pulses1[0], pulses2[0], &SHELL_CODE_TABLE1);
	encode_split(range, pulses0[0], pulses1[0], &SHELL_CODE_TABLE0);
	encode_split(range, pulses0[2], pulses1[1], &SHELL_CODE_TABLE0);

	encode_split(range, pulses1[2], pulses2[1], &SHELL_CODE_TABLE1);
	encode_split(range, pulses0[4], pulses1[2], &SHELL_CODE_TABLE0);
	encode_split(range, pulses0[6], pulses1[3], &SHELL_CODE_TABLE0);

	encode_split(range, pulses2[2], pulses3[1], &SHELL_CODE_TABLE2);

	encode_split(range, pulses1[4], pulses2[2], &SHELL_CODE_TABLE1);
	encode_split(range, pulses0[8], pulses1[4], &SHELL_CODE_TABLE0);
	encode_split(range, pulses0[10], pulses1[5], &SHELL_CODE_TABLE0);

	encode_split(range, pulses1[6], pulses2[3], &SHELL_CODE_TABLE1);
	encode_split(range, pulses0[12], pulses1[6], &SHELL_CODE_TABLE0);
	encode_split(range, pulses0[14], pulses1[7], &SHELL_CODE_TABLE0);
}

/// `silk_encode_signs`: encode the sign of each nonzero pulse, in blocks of 16 covering
/// `length` rounded to the nearest block.
fn encode_signs(
	range: &mut range::Encoder<'_>,
	pulses: &[i8; MAX_FRAME_LENGTH],
	length: usize,
	signal_type: SignalType,
	quant_offset_type: usize,
	sum_pulses: &[i32; MAX_NB_SHELL_BLOCKS],
) {
	let icdf_ptr = &SIGN_ICDF[7 * (quant_offset_type + ((signal_type as usize) << 1))..];
	let blocks = (length + SHELL_CODEC_FRAME_LENGTH / 2) >> 4;
	for (block, &p) in pulses
		.as_chunks::<SHELL_CODEC_FRAME_LENGTH>()
		.0
		.iter()
		.zip(sum_pulses)
		.take(blocks)
	{
		if p > 0 {
			let icdf = [icdf_ptr[(p & 0x1f).min(6) as usize], 0];
			for &q in block.iter().filter(|&&q| q != 0) {
				// `silk_enc_map`: 0 for negative, 1 for positive.
				range.icdf(usize::from(q > 0), &icdf, 8);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::super::super::pulses;
	use super::*;

	/// A deterministic pseudorandom sequence, so failures reproduce.
	fn lcg(seed: &mut u32) -> u32 {
		*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		*seed >> 8
	}

	/// Encode `input`'s first `frame_length` pulses, decode them, and compare.
	fn round_trip(input: &[i8; MAX_FRAME_LENGTH], frame_length: usize, signal_type: SignalType, offset: usize) {
		let mut buf = [0u8; 1500];
		let mut encoded = *input;
		let mut encoder = range::Encoder::new(&mut buf);
		encode(&mut encoder, signal_type, offset, &mut encoded, frame_length);
		let bytes = encoder.finish().expect("the buffer fits a frame");

		let mut decoder = range::Decoder::new(bytes);
		let mut decoded = [0i16; MAX_FRAME_LENGTH];
		pulses::decode(&mut decoder, &mut decoded, signal_type, offset, frame_length);
		for (i, (&want, &got)) in input.iter().zip(&decoded).take(frame_length).enumerate() {
			assert_eq!(i16::from(want), got, "pulse {i} of {frame_length}");
		}
	}

	#[test]
	fn decoding_recovers_the_pulses() {
		let mut seed = 7;
		// 10 and 20 ms at 8, 12, and 16 kHz; 10 ms at 12 kHz pads its last block.
		for frame_length in [80, 120, 160, 240, 320] {
			for signal_type in [SignalType::Inactive, SignalType::Unvoiced, SignalType::Voiced] {
				for offset in 0..2 {
					// From silence through sparse to dense blocks, then amplitudes needing the escape.
					for max in [0, 1, 2, 5, 20, 60, 127] {
						let mut input = [0i8; MAX_FRAME_LENGTH];
						for pulse in &mut input[..frame_length] {
							let magnitude = (lcg(&mut seed) % (max + 1)) as i8;
							let nonzero = max <= 2 || lcg(&mut seed).is_multiple_of(3);
							*pulse = match (nonzero, lcg(&mut seed).is_multiple_of(2)) {
								(false, _) => 0,
								(true, false) => magnitude,
								(true, true) => -magnitude,
							};
						}
						// Stale pulses past the frame must not leak into the padded block.
						for pulse in &mut input[frame_length..] {
							*pulse = lcg(&mut seed) as i8;
						}
						round_trip(&input, frame_length, signal_type, offset);
					}
				}
			}
		}
	}

	#[test]
	fn extreme_blocks_round_trip() {
		let mut input = [0i8; MAX_FRAME_LENGTH];
		// A block of maximal amplitudes, -128 included, needs many escapes.
		for (i, pulse) in input[..16].iter_mut().enumerate() {
			*pulse = if i % 2 == 0 { -128 } else { 127 };
		}
		// A lone large pulse.
		input[40] = -100;
		// A block total of 17, though every pair, quad, and octet fits.
		input[48..63].fill(1);
		input[63] = 2;
		round_trip(&input, 320, SignalType::Voiced, 1);
	}

	#[test]
	fn padding_zeroes_the_partial_block() {
		let mut pulses = [9i8; MAX_FRAME_LENGTH];
		let mut buf = [0u8; 1500];
		let mut encoder = range::Encoder::new(&mut buf);
		encode(&mut encoder, SignalType::Unvoiced, 0, &mut pulses, 120);
		assert!(pulses[120..136].iter().all(|&p| p == 0));
		assert!(pulses[136..].iter().all(|&p| p == 9));
	}

	#[test]
	fn block_counts_respect_every_tree_level() {
		let mut block = [0i32; 16];
		block[0] = 8;
		assert_eq!(combine_and_check(&block), Some(8));
		block[1] = 1;
		assert_eq!(combine_and_check(&block), None, "a pair of 9 exceeds 8");
		block = [4; 16];
		assert_eq!(combine_and_check(&block), None, "a quad of 16 exceeds 10");
		block = [1; 16];
		assert_eq!(combine_and_check(&block), Some(16));
		block[0] = 2;
		assert_eq!(combine_and_check(&block), None, "a total of 17 exceeds 16");
	}
}
