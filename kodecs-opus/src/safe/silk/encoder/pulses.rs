//! Excitation pulse encoding, from silk/encode_pulses.c, shell_coder.c, and code_signs.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::SignalType;
use super::super::MAX_FRAME_LENGTH;
use super::range;

/// `silk_encode_pulses`: encode `frame_length` pulses, zero-padding `pulses` to whole shell
/// blocks as C does.
pub(super) fn encode(
	range: &mut range::Encoder<'_>,
	signal_type: SignalType,
	quant_offset_type: usize,
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	frame_length: usize,
) {
	let _ = (range, signal_type, quant_offset_type, pulses, frame_length);
	todo!("silk_encode_pulses")
}
