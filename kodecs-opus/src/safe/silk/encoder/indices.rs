//! Side information encoding, from silk/encode_indices.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::Indices;
use super::{range, Coding, Config, EcPrev};

/// `silk_encode_indices`: encode a frame's (or a redundant frame's) side information,
/// conditioned on and updating `prev`.
pub(super) fn encode(range: &mut range::Encoder<'_>, indices: &Indices, config: &Config, prev: &mut EcPrev, coding: Coding) {
	let _ = (range, indices, config, prev, coding);
	todo!("silk_encode_indices")
}
