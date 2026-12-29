//! opurs 0.1.0, another Rust port of libopus, behind the harness's traits, for the benchmarks.

use std::sync::{Mutex, MutexGuard, PoisonError};

use kodecs_opus_harness::{Application, Decode, DecoderConfig, Encode, EncoderConfig, Error, InbandFec, Signal};
use opurs::{Bitrate, Channels, Complexity, Dtx, Input, PacketLoss, SampleRate, internals, multistream};

/// Which of opurs's kernels run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kernels {
	/// The best the CPU has, as opurs ships.
	Simd,
	/// None with SIMD intrinsics.
	Scalar,
}

/// Holds opurs's process-wide cap on the kernels it picks, and lifts it on drop.
struct Cap(#[expect(dead_code, reason = "held for its drop")] MutexGuard<'static, ()>);

impl Kernels {
	/// Keep opurs to these kernels while the result lives.
	///
	/// Every call into opurs holds one, not just the constructors: its SILK decoder picks kernels
	/// again on each reset, including the ones a packet causes by switching from CELT to SILK.
	fn hold(self) -> Cap {
		static LOCK: Mutex<()> = Mutex::new(());
		// Each holder sets the cap itself, so one that panicked left nothing behind.
		let guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
		internals::set_arch_cap(match self {
			Self::Simd => -1,
			Self::Scalar => 0,
		});
		Cap(guard)
	}

	/// A decoder for `config`.
	pub fn decoder(self, config: &DecoderConfig) -> Result<Box<dyn Decode>, Error> {
		let _cap = self.hold();
		let rate = SampleRate::try_from(config.sample_rate).map_err(error)?;
		let mapping = &config.mapping;
		let inner = match (mapping.streams, mapping.coupled, &mapping.table[..]) {
			(1, 0, [0]) => Inner::Single(opurs::Decoder::new(rate, Channels::Mono).map_err(error)?),
			(1, 1, [0, 1]) => Inner::Single(opurs::Decoder::new(rate, Channels::Stereo).map_err(error)?),
			(streams, coupled, table) => {
				let layout = multistream::Layout::new(streams, coupled, table).map_err(error)?;
				Inner::Multi(multistream::Decoder::new(rate, &layout).map_err(error)?)
			}
		};
		let mut decoder = Decoder { kernels: self, inner };
		decoder.inner.set_gain(config.gain);
		Ok(Box::new(decoder))
	}

	/// A mono or stereo encoder for `config`, at kodecs-opus's fixed complexity.
	pub fn encoder(self, config: &EncoderConfig) -> Result<Box<dyn Encode>, Error> {
		let _cap = self.hold();
		let application = match config.application {
			Application::Voip => opurs::Application::Voip,
			Application::Audio => opurs::Application::Audio,
			_ => return Err(Error::BadArg),
		};
		let mut inner = opurs::Encoder::new(
			SampleRate::try_from(config.sample_rate).map_err(error)?,
			Channels::try_from(config.channels).map_err(error)?,
			application,
		)
		.map_err(error)?;
		assert_eq!(inner.complexity(), Complexity::try_from(9).map_err(error)?);
		inner.set_bitrate(Bitrate::try_from(config.bitrate).map_err(error)?);
		inner.set_signal(signal(config.signal)?);
		inner.set_dtx(dtx(config.dtx));
		Ok(Box::new(Encoder { kernels: self, inner }))
	}
}

impl Drop for Cap {
	fn drop(&mut self) {
		internals::set_arch_cap(-1);
	}
}

fn error(err: opurs::Error) -> Error {
	match err {
		opurs::Error::BadArg => Error::BadArg,
		opurs::Error::BufferTooSmall => Error::BufferTooSmall,
		opurs::Error::InvalidPacket => Error::InvalidPacket,
		opurs::Error::AllocFail => Error::AllocFail,
		_ => Error::Internal,
	}
}

fn signal(signal: Signal) -> Result<Option<opurs::Signal>, Error> {
	Ok(match signal {
		Signal::Auto => None,
		Signal::Voice => Some(opurs::Signal::Voice),
		Signal::Music => Some(opurs::Signal::Music),
		_ => return Err(Error::BadArg),
	})
}

fn dtx(dtx: bool) -> Dtx {
	if dtx { Dtx::Enabled } else { Dtx::Disabled }
}

/// opurs's decoder of one stream, or of several.
#[expect(clippy::large_enum_variant, reason = "always boxed by its Decoder")]
enum Inner {
	Single(opurs::Decoder),
	Multi(multistream::Decoder),
}

impl Inner {
	fn set_gain(&mut self, gain: i16) {
		match self {
			Self::Single(decoder) => decoder.set_gain(gain),
			Self::Multi(decoder) => decoder.set_gain(gain),
		}
	}
}

struct Decoder {
	kernels: Kernels,
	inner: Inner,
}

impl Decoder {
	fn float(&mut self, input: Input<'_>, pcm: &mut [f32]) -> Result<usize, Error> {
		let _cap = self.kernels.hold();
		match &mut self.inner {
			Inner::Single(decoder) => decoder.decode_float(input, pcm),
			Inner::Multi(decoder) => decoder.decode_float(input, pcm),
		}
		.map_err(error)
	}

	fn int(&mut self, input: Input<'_>, pcm: &mut [i16]) -> Result<usize, Error> {
		let _cap = self.kernels.hold();
		match &mut self.inner {
			Inner::Single(decoder) => decoder.decode(input, pcm),
			Inner::Multi(decoder) => decoder.decode(input, pcm),
		}
		.map_err(error)
	}
}

impl Decode for Decoder {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.float(Input::Packet(packet), pcm)
	}

	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.int(Input::Packet(packet), pcm)
	}

	fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, Error> {
		self.float(Input::Lost, pcm)
	}

	fn conceal_i16(&mut self, pcm: &mut [i16]) -> Result<usize, Error> {
		self.int(Input::Lost, pcm)
	}

	fn decode_fec(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.float(Input::Fec(packet), pcm)
	}

	fn decode_fec_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.int(Input::Fec(packet), pcm)
	}

	fn reset(&mut self) -> Result<(), Error> {
		let _cap = self.kernels.hold();
		match &mut self.inner {
			Inner::Single(decoder) => decoder.reset(),
			Inner::Multi(decoder) => decoder.reset(),
		}
		Ok(())
	}

	fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		self.inner.set_gain(gain);
		Ok(())
	}

	fn final_range(&self) -> Result<u32, Error> {
		Ok(match &self.inner {
			Inner::Single(decoder) => decoder.final_range(),
			Inner::Multi(decoder) => decoder.final_range(),
		})
	}
}

struct Encoder {
	kernels: Kernels,
	inner: opurs::Encoder,
}

impl Encode for Encoder {
	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		let _cap = self.kernels.hold();
		self.inner.encode_float(pcm, packet).map_err(error)
	}

	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		let _cap = self.kernels.hold();
		self.inner.encode(pcm, packet).map_err(error)
	}

	fn reset(&mut self) -> Result<(), Error> {
		let _cap = self.kernels.hold();
		self.inner.reset();
		Ok(())
	}

	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
		self.inner.set_bitrate(Bitrate::try_from(bitrate).map_err(error)?);
		Ok(())
	}

	fn set_signal(&mut self, hint: Signal) -> Result<(), Error> {
		self.inner.set_signal(signal(hint)?);
		Ok(())
	}

	fn set_dtx(&mut self, enabled: bool) -> Result<(), Error> {
		self.inner.set_dtx(dtx(enabled));
		Ok(())
	}

	fn set_inband_fec(&mut self, mode: InbandFec) -> Result<(), Error> {
		self.inner.set_inband_fec(match mode {
			InbandFec::Off => opurs::InbandFec::Disabled,
			InbandFec::On => opurs::InbandFec::Enabled,
			InbandFec::ExceptMusic => opurs::InbandFec::EnabledWithoutSilkSwitch,
			_ => return Err(Error::BadArg),
		});
		Ok(())
	}

	fn set_packet_loss_perc(&mut self, loss: u8) -> Result<(), Error> {
		self.inner.set_packet_loss(PacketLoss::try_from(loss).map_err(error)?);
		Ok(())
	}

	fn bitrate(&self) -> Result<u32, Error> {
		Ok(self.inner.bitrate())
	}

	fn in_dtx(&self) -> Result<bool, Error> {
		Ok(self.inner.in_dtx())
	}

	fn lookahead(&self) -> Result<usize, Error> {
		Ok(self.inner.lookahead())
	}

	fn final_range(&self) -> Result<u32, Error> {
		Ok(self.inner.final_range())
	}
}
