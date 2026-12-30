//! Stand-in for the Android shell on every other target. Nothing here can be
//! constructed, so only the constructors have anything to report.

use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;

use crate::decode::HardwareFrame;
use crate::encode::I420;
use crate::{Config, DecodedFrame, EncodedFrame, Error, Timestamp};

const REASON: Error = Error::Unsupported("MediaCodec is only available on Android");

pub(crate) enum Encoder {}

impl Encoder {
	pub(crate) fn new(_: Config) -> Result<Self, Error> {
		Err(REASON)
	}

	pub(crate) fn encode(&mut self, _: Timestamp, _: I420<'_>, _: bool) -> Result<(), Error> {
		match *self {}
	}

	pub(crate) fn receive(&mut self) -> Result<Option<EncodedFrame>, Error> {
		match *self {}
	}

	pub(crate) fn finish(&mut self) -> Result<(), Error> {
		match *self {}
	}

	pub(crate) fn set_bitrate(&mut self, _: NonZeroU32) -> Result<(), Error> {
		match *self {}
	}
}

pub(crate) enum Decoder {}

impl Decoder {
	pub(crate) fn new(_: Config) -> Result<Self, Error> {
		Err(REASON)
	}

	pub(crate) fn decode(&mut self, _: Timestamp, _: &[u8]) -> Result<(), Error> {
		match *self {}
	}

	pub(crate) fn receive(&mut self) -> Result<Option<HardwareFrame>, Error> {
		match *self {}
	}

	pub(crate) fn finish(&mut self) -> Result<(), Error> {
		match *self {}
	}
}

pub(crate) enum RetainedImage {}

impl RetainedImage {
	pub(crate) fn as_ptr(&self) -> NonNull<c_void> {
		match *self {}
	}

	pub(crate) fn read_i420(_: &HardwareFrame) -> Result<DecodedFrame, Error> {
		Err(REASON)
	}
}
