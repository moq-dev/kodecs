// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

mod raw;
pub use raw::*;

use std::ops::Range;

/// Maximum number of channels in the SPA position array.
pub const MAX_CHANNELS: usize = crate::spa::sys::SPA_AUDIO_MAX_CHANNELS as usize;

/// Audio sample encoding and channel layout. Interleaved samples alternate channels
/// within each frame. Planar formats store each channel in a separate plane.
#[repr(transparent)]
#[derive(Debug, PartialEq, PartialOrd, Eq, Clone, Copy)]
pub struct AudioFormat(pub u32);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl AudioFormat {
	/// Unspecified audio format.
	pub const Unknown: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_UNKNOWN);
	/// Encoded audio with a codec-specific layout.
	pub const Encoded: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_ENCODED);
	/// Interleaved 8-bit signed PCM.
	pub const S8: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S8);
	/// Interleaved 8-bit unsigned PCM.
	pub const U8: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U8);
	/// Interleaved little-endian 16-bit signed PCM.
	pub const S16LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S16_LE);
	/// Interleaved big-endian 16-bit signed PCM.
	pub const S16BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S16_BE);
	/// Interleaved little-endian 16-bit unsigned PCM.
	pub const U16LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U16_LE);
	/// Interleaved big-endian 16-bit unsigned PCM.
	pub const U16BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U16_BE);
	/// Interleaved little-endian 24-bit signed PCM in 32-bit words.
	pub const S24_32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_32_LE);
	/// Interleaved big-endian 24-bit signed PCM in 32-bit words.
	pub const S24_32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_32_BE);
	/// Interleaved little-endian 24-bit unsigned PCM in 32-bit words.
	pub const U24_32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_32_LE);
	/// Interleaved big-endian 24-bit unsigned PCM in 32-bit words.
	pub const U24_32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_32_BE);
	/// Interleaved little-endian 32-bit signed PCM.
	pub const S32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S32_LE);
	/// Interleaved big-endian 32-bit signed PCM.
	pub const S32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S32_BE);
	/// Interleaved little-endian 32-bit unsigned PCM.
	pub const U32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U32_LE);
	/// Interleaved big-endian 32-bit unsigned PCM.
	pub const U32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U32_BE);
	/// Interleaved little-endian 24-bit signed PCM in three bytes per sample.
	pub const S24LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_LE);
	/// Interleaved big-endian 24-bit signed PCM in three bytes per sample.
	pub const S24BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_BE);
	/// Interleaved little-endian 24-bit unsigned PCM in three bytes per sample.
	pub const U24LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_LE);
	/// Interleaved big-endian 24-bit unsigned PCM in three bytes per sample.
	pub const U24BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U24_BE);
	/// Interleaved little-endian 20-bit signed PCM in three bytes per sample.
	pub const S20LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S20_LE);
	/// Interleaved big-endian 20-bit signed PCM in three bytes per sample.
	pub const S20BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S20_BE);
	/// Interleaved little-endian 20-bit unsigned PCM in three bytes per sample.
	pub const U20LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U20_LE);
	/// Interleaved big-endian 20-bit unsigned PCM in three bytes per sample.
	pub const U20BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U20_BE);
	/// Interleaved little-endian 18-bit signed PCM in three bytes per sample.
	pub const S18LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S18_LE);
	/// Interleaved big-endian 18-bit signed PCM in three bytes per sample.
	pub const S18BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S18_BE);
	/// Interleaved little-endian 18-bit unsigned PCM in three bytes per sample.
	pub const U18LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U18_LE);
	/// Interleaved big-endian 18-bit unsigned PCM in three bytes per sample.
	pub const U18BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U18_BE);
	/// Interleaved little-endian 32-bit floating-point PCM.
	pub const F32LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F32_LE);
	/// Interleaved big-endian 32-bit floating-point PCM.
	pub const F32BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F32_BE);
	/// Interleaved little-endian 64-bit floating-point PCM.
	pub const F64LE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F64_LE);
	/// Interleaved big-endian 64-bit floating-point PCM.
	pub const F64BE: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F64_BE);
	/// Interleaved 8-bit μ-law audio.
	pub const ULAW: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_ULAW);
	/// Interleaved 8-bit A-law audio.
	pub const ALAW: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_ALAW);

	/// Interleaved native-endian 16-bit signed PCM.
	pub const S16: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S16_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S16_BE
	});
	/// Interleaved native-endian 16-bit unsigned PCM.
	pub const U16: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U16_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U16_BE
	});
	/// Interleaved native-endian 18-bit signed PCM in three bytes per sample.
	pub const S18: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S18_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S18_BE
	});
	/// Interleaved native-endian 18-bit unsigned PCM in three bytes per sample.
	pub const U18: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U18_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U18_BE
	});
	/// Interleaved native-endian 20-bit signed PCM in three bytes per sample.
	pub const S20: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S20_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S20_BE
	});
	/// Interleaved native-endian 20-bit unsigned PCM in three bytes per sample.
	pub const U20: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U20_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U20_BE
	});
	/// Interleaved native-endian 24-bit signed PCM in three bytes per sample.
	pub const S24: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S24_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S24_BE
	});
	/// Interleaved native-endian 24-bit unsigned PCM in three bytes per sample.
	pub const U24: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U24_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U24_BE
	});
	/// Interleaved native-endian 32-bit signed PCM.
	pub const S32: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_S32_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_S32_BE
	});
	/// Interleaved native-endian 32-bit unsigned PCM.
	pub const U32: Self = Self(if cfg!(target_endian = "little") {
		crate::spa::sys::SPA_AUDIO_FORMAT_U32_LE
	} else {
		crate::spa::sys::SPA_AUDIO_FORMAT_U32_BE
	});

	/// Planar 8-bit unsigned PCM.
	pub const U8P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_U8P);
	/// Planar native-endian 16-bit signed PCM.
	pub const S16P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S16P);
	/// Planar native-endian 24-bit signed PCM in 32-bit words.
	pub const S24_32P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24_32P);
	/// Planar native-endian 32-bit signed PCM.
	pub const S32P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S32P);
	/// Planar native-endian 24-bit signed PCM in three bytes per sample.
	pub const S24P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S24P);
	/// Planar native-endian 32-bit floating-point PCM.
	pub const F32P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F32P);
	/// Planar native-endian 64-bit floating-point PCM.
	pub const F64P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_F64P);
	/// Planar 8-bit signed PCM.
	pub const S8P: Self = Self(crate::spa::sys::SPA_AUDIO_FORMAT_S8P);

	const INTERLEAVED_RANGE: Range<Self> = Self::S8..Self(crate::spa::sys::SPA_AUDIO_FORMAT_START_Planar);
	const PLANAR_RANGE: Range<Self> = Self::U8P..Self(crate::spa::sys::SPA_AUDIO_FORMAT_START_Other);

	/// Whether successive channels share a single interleaved plane.
	pub fn is_interleaved(&self) -> bool {
		Self::INTERLEAVED_RANGE.contains(self)
	}

	/// Whether each channel occupies its own plane.
	pub fn is_planar(&self) -> bool {
		Self::PLANAR_RANGE.contains(self)
	}

	/// Obtain an [`AudioFormat`] from a raw `spa_audio_format` variant.
	pub fn from_raw(raw: u32) -> Self {
		Self(raw)
	}

	/// Get the raw `spa_audio_format` representing this `AudioFormat`.
	pub fn as_raw(&self) -> u32 {
		self.0
	}
}

/// The speaker position of an audio channel.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct AudioChannel(pub u32);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl AudioChannel {
	/// Unspecified position.
	pub const Unknown: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_UNKNOWN);
	/// Not available.
	pub const NA: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_NA);
	/// Mono stream.
	pub const Mono: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_MONO);
	/// Front left.
	pub const FL: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FL);
	/// Front right.
	pub const FR: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FR);
	/// Front center.
	pub const FC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FC);
	/// Low-frequency effects.
	pub const LFE: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_LFE);
	/// Side left.
	pub const SL: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_SL);
	/// Side right.
	pub const SR: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_SR);
	/// Front left of center.
	pub const FLC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FLC);
	/// Front right of center.
	pub const FRC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FRC);
	/// Rear center.
	pub const RC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_RC);
	/// Rear left.
	pub const RL: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_RL);
	/// Rear right.
	pub const RR: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_RR);
	/// Top center.
	pub const TC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TC);
	/// Top front left.
	pub const TFL: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TFL);
	/// Top front center.
	pub const TFC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TFC);
	/// Top front right.
	pub const TFR: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TFR);
	/// Top rear left.
	pub const TRL: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TRL);
	/// Top rear center.
	pub const TRC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TRC);
	/// Top rear right.
	pub const TRR: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TRR);
	/// Rear left of center.
	pub const RLC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_RLC);
	/// Rear right of center.
	pub const RRC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_RRC);
	/// Front left wide.
	pub const FLW: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FLW);
	/// Front right wide.
	pub const FRW: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FRW);
	/// Second low-frequency effects.
	pub const LFE2: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_LFE2);
	/// Front left high.
	pub const FLH: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FLH);
	/// Front center high.
	pub const FCH: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FCH);
	/// Front right high.
	pub const FRH: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_FRH);
	/// Top front left of center.
	pub const TFLC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TFLC);
	/// Top front right of center.
	pub const TFRC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TFRC);
	/// Top side left.
	pub const TSL: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TSL);
	/// Top side right.
	pub const TSR: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_TSR);
	/// Left low-frequency effects.
	pub const LLFE: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_LLFE);
	/// Right low-frequency effects.
	pub const RLFE: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_RLFE);
	/// Bottom center.
	pub const BC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_BC);
	/// Bottom left of center.
	pub const BLC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_BLC);
	/// Bottom right of center.
	pub const BRC: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_BRC);
	/// First auxiliary channel. The rest follow it in order, through 4095 past it.
	pub const AUX0: Self = Self(crate::spa::sys::SPA_AUDIO_CHANNEL_AUX0);

	/// Obtain an [`AudioChannel`] from a raw `spa_audio_channel` variant.
	pub fn from_raw(raw: u32) -> Self {
		Self(raw)
	}

	/// Get the raw `spa_audio_channel` representing this `AudioChannel`.
	pub fn as_raw(&self) -> u32 {
		self.0
	}
}
