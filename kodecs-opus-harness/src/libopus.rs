//! C libopus, loaded at runtime.
//!
//! The build script compiles each release into a shared library without SIMD or runtime CPU
//! detection, matching kodecs-opus's scalar port, and again with them, as it ships, for the
//! benchmarks. Loading the libraries at runtime lets both run in one process.
//! Cargo and swole put their directories on the loader's search path, so a binary started without
//! either finds none of them.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

use kodecs_opus::SampleRate;

use crate::{Application, Decode, DecoderConfig, Encode, EncoderConfig, Error, InbandFec, Mapping, Signal, Version};

const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_APPLICATION_AUDIO: c_int = 2049;
const OPUS_AUTO: c_int = -1000;
const OPUS_SIGNAL_VOICE: c_int = 3001;
const OPUS_SIGNAL_MUSIC: c_int = 3002;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_GET_BITRATE_REQUEST: c_int = 4003;
const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;
const OPUS_SET_PACKET_LOSS_PERC_REQUEST: c_int = 4014;
const OPUS_SET_DTX_REQUEST: c_int = 4016;
const OPUS_SET_FORCE_CHANNELS_REQUEST: c_int = 4022;
const OPUS_SET_SIGNAL_REQUEST: c_int = 4024;
const OPUS_GET_LOOKAHEAD_REQUEST: c_int = 4027;
const OPUS_RESET_STATE: c_int = 4028;
const OPUS_GET_FINAL_RANGE_REQUEST: c_int = 4031;
const OPUS_SET_GAIN_REQUEST: c_int = 4034;
const OPUS_GET_IN_DTX_REQUEST: c_int = 4049;

type Create = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void;
type Ctl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);
type EncodeFloat = unsafe extern "C" fn(*mut c_void, *const f32, c_int, *mut u8, i32) -> i32;

/// How the build script compiled a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Build {
	/// Without SIMD or floating-point contraction, for bit-exact comparison.
	Scalar,
	/// As `./configure` builds it by default, with SIMD and runtime CPU detection.
	#[cfg(libopus_simd)]
	Simd,
}

/// The entry points a single-stream and a multistream decoder share the prototypes of.
struct DecoderApi {
	decode_float: unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut f32, c_int, c_int) -> c_int,
	decode_i16: unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int,
	ctl: Ctl,
	destroy: Destroy,
}

/// One C libopus build's entry points.
pub struct Library {
	/// Kept loaded, in a static, for as long as the functions below are called.
	_library: libloading::Library,
	single_create: unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void,
	single: DecoderApi,
	multistream_create: unsafe extern "C" fn(i32, c_int, c_int, c_int, *const u8, *mut c_int) -> *mut c_void,
	multistream: DecoderApi,
	encoder_create: Create,
	encode_float: EncodeFloat,
	encode_i16: unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32,
	encoder_ctl: Ctl,
	encoder_destroy: Destroy,
	surround_create:
		unsafe extern "C" fn(i32, c_int, c_int, *mut c_int, *mut c_int, *mut u8, c_int, *mut c_int) -> *mut c_void,
	surround_encode_float: EncodeFloat,
	surround_ctl: Ctl,
	surround_destroy: Destroy,
	packet_parse: unsafe extern "C" fn(*const u8, i32, *mut u8, *mut *const u8, *mut i16, *mut c_int) -> c_int,
	packet_has_lbrr: unsafe extern "C" fn(*const u8, i32) -> c_int,
	packet_samples_per_frame: unsafe extern "C" fn(*const u8, i32) -> c_int,
}

impl Library {
	/// Release `version` as `build`, loaded on first use, wherever the executable is: rustdoc runs
	/// this example from a directory of its own, as `swole bench` and `swole sim` run the benches.
	///
	/// ```
	/// use kodecs_opus_harness::Version;
	/// use kodecs_opus_harness::libopus::{Build, Library};
	///
	/// Library::load(Version::V1_6_1, Build::Scalar);
	/// ```
	///
	/// # Panics
	///
	/// When the library the build script made is gone, or reports another release.
	pub fn load(version: Version, build: Build) -> &'static Self {
		static V1_6_1: OnceLock<Library> = OnceLock::new();
		#[cfg(libopus_simd)]
		static V1_6_1_SIMD: OnceLock<Library> = OnceLock::new();
		let (cell, suffix) = match (version, build) {
			(Version::V1_6_1, Build::Scalar) => (&V1_6_1, ""),
			#[cfg(libopus_simd)]
			(Version::V1_6_1, Build::Simd) => (&V1_6_1_SIMD, "-simd"),
		};
		cell.get_or_init(|| {
			let name = libloading::library_filename(format!("opus-{version}{suffix}"));
			let name = name.display();
			// SAFETY: libopus's initializers only set up its own static tables.
			let library = unsafe { libloading::Library::new(name.to_string()) }
				.unwrap_or_else(|err| panic!("loading {name}, which needs Cargo's or swole's library path: {err}"));
			// SAFETY: opus_get_version_string takes nothing and returns a static C string.
			let reported = unsafe {
				let get: unsafe extern "C" fn() -> *const c_char = symbol(&library, "opus_get_version_string");
				CStr::from_ptr(get()).to_string_lossy().into_owned()
			};
			assert_eq!(reported, format!("libopus {version}"), "{name} is another release");
			Self::bind(library)
		})
	}

	/// The entry points of `library`, which the result keeps loaded.
	fn bind(library: libloading::Library) -> Self {
		// SAFETY: each type matches the prototype in libopus's public headers, and the library
		// moves into the result, which lives in a static and is never dropped.
		unsafe {
			Self {
				single_create: symbol(&library, "opus_decoder_create"),
				single: DecoderApi {
					decode_float: symbol(&library, "opus_decode_float"),
					decode_i16: symbol(&library, "opus_decode"),
					ctl: symbol(&library, "opus_decoder_ctl"),
					destroy: symbol(&library, "opus_decoder_destroy"),
				},
				multistream_create: symbol(&library, "opus_multistream_decoder_create"),
				multistream: DecoderApi {
					decode_float: symbol(&library, "opus_multistream_decode_float"),
					decode_i16: symbol(&library, "opus_multistream_decode"),
					ctl: symbol(&library, "opus_multistream_decoder_ctl"),
					destroy: symbol(&library, "opus_multistream_decoder_destroy"),
				},
				encoder_create: symbol(&library, "opus_encoder_create"),
				encode_float: symbol(&library, "opus_encode_float"),
				encode_i16: symbol(&library, "opus_encode"),
				encoder_ctl: symbol(&library, "opus_encoder_ctl"),
				encoder_destroy: symbol(&library, "opus_encoder_destroy"),
				surround_create: symbol(&library, "opus_multistream_surround_encoder_create"),
				surround_encode_float: symbol(&library, "opus_multistream_encode_float"),
				surround_ctl: symbol(&library, "opus_multistream_encoder_ctl"),
				surround_destroy: symbol(&library, "opus_multistream_encoder_destroy"),
				packet_parse: symbol(&library, "opus_packet_parse"),
				packet_has_lbrr: symbol(&library, "opus_packet_has_lbrr"),
				packet_samples_per_frame: symbol(&library, "opus_packet_get_samples_per_frame"),
				_library: library,
			}
		}
	}

	/// The size of each frame in `packet`, as [`kodecs_opus::packet::frame_sizes`] gives them.
	pub fn frame_sizes(&self, packet: &[u8]) -> Result<Vec<usize>, Error> {
		let len = i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		// The most frames a packet holds, and libopus writes no more.
		let mut sizes = [0i16; 48];
		// SAFETY: libopus reads `len` bytes of `packet` and writes at most 48 sizes. The other
		// out-pointers are optional.
		let count = unsafe {
			(self.packet_parse)(
				packet.as_ptr(),
				len,
				std::ptr::null_mut(),
				std::ptr::null_mut(),
				sizes.as_mut_ptr(),
				std::ptr::null_mut(),
			)
		};
		let count = check(count)? as usize;
		Ok(sizes[..count].iter().map(|&size| size as usize).collect())
	}

	/// Whether `packet`'s first frame has in-band FEC, as [`kodecs_opus::packet::has_lbrr`] tells.
	///
	/// libopus itself reads the TOC before checking for one, and skips framing checks for CELT, so
	/// this parses the packet first.
	pub fn has_lbrr(&self, packet: &[u8]) -> Result<bool, Error> {
		self.frame_sizes(packet)?;
		let len = i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		// SAFETY: a packet that parsed has a TOC, and libopus reads at most `len` bytes.
		Ok(check(unsafe { (self.packet_has_lbrr)(packet.as_ptr(), len) })? != 0)
	}

	/// Samples per channel in each of `packet`'s frames, or `None` for an empty packet.
	pub fn samples_per_frame(&self, packet: &[u8], sample_rate: SampleRate) -> Option<usize> {
		let toc = packet.first()?;
		// SAFETY: libopus reads only the TOC byte.
		let samples = unsafe { (self.packet_samples_per_frame)(toc, sample_rate.hz() as i32) };
		Some(samples as usize)
	}

	/// A multistream decoder, which decodes family 0 too, as moq-audio's does.
	pub fn decoder(&'static self, config: &DecoderConfig) -> Result<Decoder, Error> {
		let rate = i32::try_from(config.sample_rate).map_err(|_| Error::BadArg)?;
		let channels = c_int::try_from(config.mapping.table.len()).map_err(|_| Error::BadArg)?;
		let mut err = 0;
		// SAFETY: libopus reads `channels` entries of the table, all of it.
		let inner = unsafe {
			(self.multistream_create)(
				rate,
				channels,
				config.mapping.streams.into(),
				config.mapping.coupled.into(),
				config.mapping.table.as_ptr(),
				&mut err,
			)
		};
		check(err)?;
		Decoder::new(&self.multistream, inner, config.mapping.table.len(), config.gain)
	}

	/// A single-stream decoder of one or two channels, with `gain` in Q7.8 dB. Unlike
	/// [`Self::decoder`], its in-band FEC recovers gaps shorter than the carrier.
	pub fn single_decoder(&'static self, sample_rate: u32, channels: u8, gain: i16) -> Result<Decoder, Error> {
		let rate = i32::try_from(sample_rate).map_err(|_| Error::BadArg)?;
		let mut err = 0;
		// SAFETY: `err` is a valid out-pointer; libopus checks every other argument.
		let inner = unsafe { (self.single_create)(rate, channels.into(), &mut err) };
		check(err)?;
		Decoder::new(&self.single, inner, channels.into(), gain)
	}

	/// An encoder: a single stream for one or two channels, or a family 1 surround
	/// multistream encoder for more.
	pub fn encoder(&'static self, config: &EncoderConfig) -> Result<Encoder, Error> {
		let rate = i32::try_from(config.sample_rate).map_err(|_| Error::BadArg)?;
		let application = match config.application {
			Application::Voip => OPUS_APPLICATION_VOIP,
			Application::Audio => OPUS_APPLICATION_AUDIO,
			_ => return Err(Error::BadArg),
		};
		let mut err = 0;
		let (inner, surround) = if config.channels <= 2 {
			// SAFETY: `err` is a valid out-pointer; libopus checks every other argument.
			let inner = unsafe { (self.encoder_create)(rate, config.channels.into(), application, &mut err) };
			(inner, None)
		} else {
			let (mut streams, mut coupled) = (0, 0);
			let mut table = vec![0u8; config.channels.into()];
			// SAFETY: libopus writes one table entry per channel, and the counts and `err`
			// are valid out-pointers.
			let inner = unsafe {
				(self.surround_create)(
					rate,
					config.channels.into(),
					1,
					&mut streams,
					&mut coupled,
					table.as_mut_ptr(),
					application,
					&mut err,
				)
			};
			let mapping = Mapping {
				streams: u8::try_from(streams).map_err(|_| Error::Internal)?,
				coupled: u8::try_from(coupled).map_err(|_| Error::Internal)?,
				table,
			};
			(inner, Some(mapping))
		};
		check(err)?;
		assert!(!inner.is_null(), "libopus returned no encoder and no error");
		let mut encoder = Encoder {
			library: self,
			inner,
			channels: config.channels.into(),
			surround,
		};
		let bitrate = i32::try_from(config.bitrate).map_err(|_| Error::BadArg)?;
		encoder.ctl(OPUS_SET_BITRATE_REQUEST, bitrate)?;
		encoder.set_signal(config.signal)?;
		encoder.set_dtx(config.dtx)?;
		Ok(encoder)
	}
}

/// Look up `name` in `library` as a function of type `T`.
///
/// # Safety
///
/// `T` must be the function pointer type of `name`'s C prototype, and `library` must stay
/// loaded for as long as the result is called.
unsafe fn symbol<T: Copy>(library: &libloading::Library, name: &str) -> T {
	// SAFETY: the caller guarantees the type and the library's lifetime.
	*unsafe { library.get::<T>(name.as_bytes()) }.unwrap_or_else(|err| panic!("libopus lacks {name}: {err}"))
}

/// A libopus return value, or the error its negative code names.
fn check(code: c_int) -> Result<c_int, Error> {
	match code {
		0.. => Ok(code),
		-1 => Err(Error::BadArg),
		-2 => Err(Error::BufferTooSmall),
		-4 => Err(Error::InvalidPacket),
		-7 => Err(Error::AllocFail),
		_ => Err(Error::Internal),
	}
}

/// A C libopus decoder, single stream or multistream.
pub struct Decoder {
	/// The entry points for the kind of decoder `inner` is.
	api: &'static DecoderApi,
	inner: *mut c_void,
	channels: usize,
}

impl Decoder {
	/// Own `inner`, which `api`'s matching create function returned for `channels`.
	fn new(api: &'static DecoderApi, inner: *mut c_void, channels: usize, gain: i16) -> Result<Self, Error> {
		assert!(!inner.is_null(), "libopus returned no decoder and no error");
		// Owned from here, so an error below frees it.
		let mut decoder = Self { api, inner, channels };
		decoder.set_gain(gain)?;
		Ok(decoder)
	}

	fn int(&mut self, packet: &[u8], pcm: &mut [i16], fec: bool) -> Result<usize, Error> {
		let len = i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		let frame = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		// SAFETY: the decoder is live, and the lengths bound reads to packet and
		// writes to at most frame * channels interleaved samples.
		let samples =
			unsafe { (self.api.decode_i16)(self.inner, packet.as_ptr(), len, pcm.as_mut_ptr(), frame, fec.into()) };
		Ok(check(samples)? as usize)
	}

	fn float(&mut self, packet: &[u8], pcm: &mut [f32], fec: bool) -> Result<usize, Error> {
		let len = i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		let frame_size = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		// A zero length asks libopus to conceal without reading `packet`.
		// SAFETY: `inner` is live, libopus reads `len` bytes of `packet` and writes at most
		// `frame_size * channels` samples, within `pcm`.
		let samples = unsafe {
			(self.api.decode_float)(
				self.inner,
				packet.as_ptr(),
				len,
				pcm.as_mut_ptr(),
				frame_size,
				fec.into(),
			)
		};
		Ok(check(samples)? as usize)
	}
}

impl Decode for Decoder {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.float(packet, pcm, false)
	}

	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.int(packet, pcm, false)
	}

	fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, Error> {
		self.float(&[], pcm, false)
	}

	fn conceal_i16(&mut self, pcm: &mut [i16]) -> Result<usize, Error> {
		self.int(&[], pcm, false)
	}

	fn decode_fec(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.float(packet, pcm, true)
	}

	fn decode_fec_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.int(packet, pcm, true)
	}

	fn reset(&mut self) -> Result<(), Error> {
		// SAFETY: `inner` is live and OPUS_RESET_STATE takes no arguments.
		check(unsafe { (self.api.ctl)(self.inner, OPUS_RESET_STATE) })?;
		Ok(())
	}

	fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		// SAFETY: `inner` is live and OPUS_SET_GAIN takes one int.
		check(unsafe { (self.api.ctl)(self.inner, OPUS_SET_GAIN_REQUEST, c_int::from(gain)) })?;
		Ok(())
	}

	fn final_range(&self) -> Result<u32, Error> {
		let mut range = 0u32;
		// SAFETY: `inner` is live and OPUS_GET_FINAL_RANGE writes one `opus_uint32` through the
		// pointer, to `range`.
		check(unsafe { (self.api.ctl)(self.inner, OPUS_GET_FINAL_RANGE_REQUEST, &raw mut range) })?;
		Ok(range)
	}
}

impl Drop for Decoder {
	fn drop(&mut self) {
		// SAFETY: `inner` is live and owned by this handle alone.
		unsafe { (self.api.destroy)(self.inner) };
	}
}

/// A C libopus encoder, single stream or surround.
pub struct Encoder {
	library: &'static Library,
	inner: *mut c_void,
	channels: usize,
	surround: Option<Mapping>,
}

impl Encoder {
	/// The mapping a surround encoder's packets decode with, or `None` for a single stream.
	pub fn surround(&self) -> Option<&Mapping> {
		self.surround.as_ref()
	}

	/// Let the encoder choose its coded channel count again (`OPUS_SET_FORCE_CHANNELS(OPUS_AUTO)`).
	pub fn unforce_channels(&mut self) -> Result<(), Error> {
		self.ctl(OPUS_SET_FORCE_CHANNELS_REQUEST, OPUS_AUTO)
	}

	/// The ctl entry point for this kind of encoder.
	fn ctl_fn(&self) -> Ctl {
		match self.surround {
			None => self.library.encoder_ctl,
			Some(_) => self.library.surround_ctl,
		}
	}

	fn ctl(&mut self, request: c_int, value: c_int) -> Result<(), Error> {
		// SAFETY: `inner` is live and each setter request takes one int.
		check(unsafe { self.ctl_fn()(self.inner, request, value) })?;
		Ok(())
	}

	/// Read an int getter `request`.
	fn get(&self, request: c_int) -> Result<c_int, Error> {
		let mut value: c_int = 0;
		// SAFETY: `inner` is live and each getter request writes one int through the pointer.
		check(unsafe { self.ctl_fn()(self.inner, request, &raw mut value) })?;
		Ok(value)
	}
}

impl Encode for Encoder {
	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		if self.surround.is_some() || !pcm.len().is_multiple_of(self.channels) {
			return Err(Error::BadArg);
		}
		let frame = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		let max = i32::try_from(packet.len()).unwrap_or(i32::MAX);
		// SAFETY: this is a live single-stream encoder with frame * channels
		// input samples and room for max bytes of output.
		let len = unsafe { (self.library.encode_i16)(self.inner, pcm.as_ptr(), frame, packet.as_mut_ptr(), max) };
		Ok(check(len)? as usize)
	}

	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		if !pcm.len().is_multiple_of(self.channels) {
			return Err(Error::BadArg);
		}
		let frame_size = c_int::try_from(pcm.len() / self.channels).map_err(|_| Error::BadArg)?;
		let max = i32::try_from(packet.len()).unwrap_or(i32::MAX);
		let encode = match self.surround {
			None => self.library.encode_float,
			Some(_) => self.library.surround_encode_float,
		};
		// SAFETY: `inner` is live, libopus reads `frame_size * channels` samples (all of
		// `pcm`) and writes at most `max` bytes of `packet`.
		let len = unsafe { encode(self.inner, pcm.as_ptr(), frame_size, packet.as_mut_ptr(), max) };
		Ok(check(len)? as usize)
	}

	fn reset(&mut self) -> Result<(), Error> {
		// SAFETY: `inner` is live and OPUS_RESET_STATE takes no arguments.
		check(unsafe { self.ctl_fn()(self.inner, OPUS_RESET_STATE) })?;
		Ok(())
	}

	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
		self.ctl(
			OPUS_SET_BITRATE_REQUEST,
			i32::try_from(bitrate).map_err(|_| Error::BadArg)?,
		)
	}

	fn set_signal(&mut self, signal: Signal) -> Result<(), Error> {
		let signal = match signal {
			Signal::Auto => OPUS_AUTO,
			Signal::Voice => OPUS_SIGNAL_VOICE,
			Signal::Music => OPUS_SIGNAL_MUSIC,
			_ => return Err(Error::BadArg),
		};
		self.ctl(OPUS_SET_SIGNAL_REQUEST, signal)
	}

	fn set_dtx(&mut self, dtx: bool) -> Result<(), Error> {
		self.ctl(OPUS_SET_DTX_REQUEST, dtx.into())
	}

	fn set_inband_fec(&mut self, mode: InbandFec) -> Result<(), Error> {
		let value = match mode {
			InbandFec::Off => 0,
			InbandFec::On => 1,
			InbandFec::ExceptMusic => 2,
			_ => return Err(Error::BadArg),
		};
		self.ctl(OPUS_SET_INBAND_FEC_REQUEST, value)
	}

	fn set_packet_loss_perc(&mut self, loss: u8) -> Result<(), Error> {
		self.ctl(OPUS_SET_PACKET_LOSS_PERC_REQUEST, loss.into())
	}

	fn bitrate(&self) -> Result<u32, Error> {
		u32::try_from(self.get(OPUS_GET_BITRATE_REQUEST)?).map_err(|_| Error::Internal)
	}

	fn in_dtx(&self) -> Result<bool, Error> {
		Ok(self.get(OPUS_GET_IN_DTX_REQUEST)? != 0)
	}

	fn lookahead(&self) -> Result<usize, Error> {
		usize::try_from(self.get(OPUS_GET_LOOKAHEAD_REQUEST)?).map_err(|_| Error::Internal)
	}

	fn final_range(&self) -> Result<u32, Error> {
		let mut range = 0u32;
		// SAFETY: `inner` is live and OPUS_GET_FINAL_RANGE writes one `opus_uint32` through the
		// pointer, to `range`.
		check(unsafe { self.ctl_fn()(self.inner, OPUS_GET_FINAL_RANGE_REQUEST, &raw mut range) })?;
		Ok(range)
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		let destroy = match self.surround {
			None => self.library.encoder_destroy,
			Some(_) => self.library.surround_destroy,
		};
		// SAFETY: `inner` is live and owned by this handle alone.
		unsafe { destroy(self.inner) };
	}
}

#[cfg(test)]
mod packet_tests;
