use super::{Com, Mft, Step, Texture, d3d11, media_type, memory, sample, subtype, timestamp, win};
use crate::{
	Codec, Error,
	policy::{Crop, Interlace, Timestamps, crop, refuse_fields},
};
use windows::Win32::{
	Graphics::Direct3D11::ID3D11Device,
	Media::MediaFoundation::{
		IMFAttributes, IMFDXGIDeviceManager, IMFMediaType, MF_E_ATTRIBUTENOTFOUND, MF_E_NO_MORE_TYPES,
		MF_E_NOTACCEPTING, MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
		MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MFSampleExtension_Interlaced, MFSampleExtension_SingleField,
		MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_DRAIN,
		MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFVideoArea, MFVideoFormat_NV12,
	},
};
use windows::core::GUID;

/// Spacing of the sample times fed to the MFT, which only have to increase.
const TICK: i64 = 10_000_000 / 30;

/// The HEVC MFT wants a size before the stream gives one. Any works, because the
/// parameter sets replace it through a stream change.
const PLACEHOLDER: (u32, u32) = (1920, 1080);

/// One decoded picture.
#[derive(Debug)]
#[non_exhaustive]
pub struct DecodedFrame {
	/// The visible picture, in a texture of its own on [`Decoder::device`].
	pub texture: Texture,
	/// The timestamp its access unit was submitted with.
	pub timestamp: i64,
	/// Whether the MFT marked the picture as interlaced: two fields captured at
	/// different times, woven line by line into one full-height picture. Nothing
	/// is deinterlaced.
	///
	/// `false` does not prove a picture progressive, so also consult the stream's
	/// own parameter sets. Microsoft's H.264 MFT marks every field-coded picture,
	/// but marks a frame-coded one, such as MBAFF, only from picture timing SEI,
	/// which it ignores on the first picture after each SPS. Its H.265 MFT marks
	/// nothing, and [`Decoder::decode`] refuses streams that code separate fields.
	pub interlaced: bool,
}

/// H.264 or H.265 decoder on the default GPU.
///
/// GPU vendors ship no decoder MFTs of their own. This drives Microsoft's, which
/// decodes through the GPU driver. It may decode a stream the GPU does not
/// support in software, and those pictures are uploaded to textures as well.
/// H.265 needs Microsoft's HEVC Video Extensions.
pub struct Decoder {
	mft: Mft,
	codec: Codec,
	device: ID3D11Device,
	format: Format,
	timestamps: Timestamps,
	index: i64,
	restarted: bool,
	ended: bool,
	_manager: IMFDXGIDeviceManager,
	_com: Com,
}

impl Decoder {
	/// Open a decoder. The stream supplies its own size.
	///
	/// The session blocks, so open it on a thread of its own. Opening fails on a
	/// thread in a single-threaded COM apartment, such as a window's.
	pub fn open(codec: Codec) -> Result<Self, Error> {
		let com = Com::new()?;
		let device = d3d11::device()?;
		let (mft, (manager, format)) = Mft::activate(
			MFT_CATEGORY_VIDEO_DECODER,
			MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
			subtype(codec),
			MFVideoFormat_NV12,
			|mft| {
				let manager = mft.bind(&device)?;
				let input = media_type(&subtype(codec), PLACEHOLDER.0, PLACEHOLDER.1)?;
				// SAFETY: the MFT is live and takes its own reference to the media type.
				unsafe {
					// Advisory: `flush` returns whatever the MFT still holds back.
					if let Ok(attributes) = mft.GetAttributes() {
						let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
					}
					mft.SetInputType(0, &input, 0).map_err(win("set decoder input type"))?;
				}
				Ok((manager, negotiate(mft)?))
			},
		)?;
		mft.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, "begin decoding")?;
		// Synchronous MFTs may not implement this one.
		let _ = mft.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "start decoding");
		Ok(Self {
			mft,
			codec,
			device,
			format,
			timestamps: Timestamps::default(),
			index: 0,
			restarted: false,
			ended: false,
			_manager: manager,
			_com: com,
		})
	}

	/// The device decoded textures belong to. Pass it to
	/// [`Encoder::open_d3d11`](crate::Encoder::open_d3d11) to re-encode them on the GPU.
	pub fn device(&self) -> &ID3D11Device {
		&self.device
	}

	/// Decode one Annex B access unit, returning every picture now ready in
	/// presentation order. The decoder may hold pictures back until later calls
	/// or [`flush`](Self::flush). `timestamp` is returned unchanged.
	///
	/// Pictures that are single fields fail with [`Error::Unsupported`], which
	/// includes any H.265 stream whose SPS sets `field_seq_flag`. An unreadable
	/// H.265 SPS fails with [`Error::Invalid`]. Either ends the session.
	pub fn decode(&mut self, access_unit: &[u8], timestamp: i64) -> Result<Vec<DecodedFrame>, Error> {
		if access_unit.is_empty() {
			return Err(Error::Invalid("empty access unit"));
		}
		self.run(|decoder| {
			if decoder.codec == Codec::H265 {
				refuse_fields(access_unit)?;
			}
			let buffer = memory(access_unit.len(), |out| out.copy_from_slice(access_unit))?;
			let time = decoder.index * TICK;
			let sample = sample(&buffer, time, TICK, decoder.restarted)?;
			let mut frames = Vec::new();
			// SAFETY: the MFT is live and takes its own reference to the sample.
			while let Err(error) = unsafe { decoder.mft.ProcessInput(0, &sample, 0) } {
				// It is full. Unless that frees something, retrying would spin.
				if error.code() != MF_E_NOTACCEPTING || !decoder.pull(&mut frames)? {
					return Err(win("submit an access unit")(error));
				}
			}
			decoder.restarted = false;
			decoder.timestamps.submit(time, timestamp);
			decoder.index += 1;
			decoder.pull(&mut frames)?;
			Ok(frames)
		})
	}

	/// End the stream and return the pictures still held. The next access unit
	/// starts a new stream, so it must be a keyframe.
	pub fn flush(&mut self) -> Result<Vec<DecodedFrame>, Error> {
		self.run(|decoder| {
			let mut frames = Vec::new();
			decoder.mft.message(MFT_MESSAGE_COMMAND_DRAIN, "drain the decoder")?;
			decoder.pull(&mut frames)?;
			let _ = decoder
				.mft
				.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "restart decoding");
			decoder.timestamps.clear();
			decoder.restarted = true;
			Ok(frames)
		})
	}

	/// A failure partway leaves the MFT in an unknown state, so it ends the session.
	pub(super) fn run<T>(&mut self, operation: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
		if std::mem::replace(&mut self.ended, true) {
			return Err(Error::Ended);
		}
		let output = operation(self)?;
		self.ended = false;
		Ok(output)
	}

	/// Take every picture ready, reporting whether the MFT made any progress.
	fn pull(&mut self, frames: &mut Vec<DecodedFrame>) -> Result<bool, Error> {
		let mut progress = false;
		loop {
			match self.mft.output()? {
				Step::NeedInput => return Ok(progress),
				Step::StreamChange => self.format = negotiate(&self.mft)?,
				Step::Output(None) => {}
				Step::Output(Some(sample)) => frames.push(DecodedFrame {
					interlaced: self.format.interlace.picture(
						attribute(&sample, &MFSampleExtension_Interlaced)?,
						attribute(&sample, &MFSampleExtension_SingleField)?,
					)?,
					timestamp: timestamp(&mut self.timestamps, &sample)?,
					texture: Texture::copy_from(&self.device, &sample, self.format.crop, self.format.stride)?,
				}),
			}
			progress = true;
		}
	}
}

/// The negotiated output.
struct Format {
	/// The picture's place in the coded one.
	crop: Crop,
	/// `MF_MT_DEFAULT_STRIDE`, which matters only to pictures in system memory.
	stride: Option<u32>,
	/// How fields are laid out.
	interlace: Interlace,
}

/// Accept the NV12 type the MFT offers.
fn negotiate(mft: &Mft) -> Result<Format, Error> {
	for index in 0.. {
		// SAFETY: the MFT is live.
		let media = match unsafe { mft.GetOutputAvailableType(0, index) } {
			Ok(media) => media,
			Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
			Err(error) => return Err(win("GetOutputAvailableType")(error)),
		};
		// SAFETY: the media type is live.
		if unsafe { media.GetGUID(&MF_MT_SUBTYPE) }.map_err(win("read decoder subtype"))? != MFVideoFormat_NV12 {
			continue;
		}
		// SAFETY: as above.
		let size = unsafe { media.GetUINT64(&MF_MT_FRAME_SIZE) }.map_err(win("read decoder frame size"))?;
		let crop = crop(((size >> 32) as u32, size as u32), aperture(&media)?)?;
		let interlace = Interlace::new(attribute(&media, &MF_MT_INTERLACE_MODE)?)?;
		let stride = attribute(&media, &MF_MT_DEFAULT_STRIDE)?;
		// SAFETY: the MFT is live and takes its own reference to the media type.
		unsafe { mft.SetOutputType(0, &media, 0) }.map_err(win("set decoder output type"))?;
		return Ok(Format {
			crop,
			stride,
			interlace,
		});
	}
	Err(Error::Unsupported("the decoder offers no 8-bit 4:2:0 output"))
}

/// An optional integer attribute.
fn attribute(attributes: &IMFAttributes, key: &GUID) -> Result<Option<u32>, Error> {
	// SAFETY: the attributes are live.
	match unsafe { attributes.GetUINT32(key) } {
		Ok(value) => Ok(Some(value)),
		Err(error) if error.code() == MF_E_ATTRIBUTENOTFOUND => Ok(None),
		Err(error) => Err(win("read a decoder attribute")(error)),
	}
}

/// The display aperture as `(x, y, width, height)`, if the stream has one. The
/// frame size alone is the coded size, such as 1088 rows for a 1080p stream.
pub(super) fn aperture(media: &IMFMediaType) -> Result<Option<(i64, i64, i64, i64)>, Error> {
	let (mut area, mut size) = (MFVideoArea::default(), 0);
	// SAFETY: `MFVideoArea` is plain integers, so any bytes written to it are valid.
	let blob =
		unsafe { std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), std::mem::size_of::<MFVideoArea>()) };
	let expected = blob.len();
	// SAFETY: the media type and out pointers are live. It fails if the blob does not fit.
	match unsafe { media.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, blob, Some(&mut size)) } {
		Ok(()) => {}
		Err(error) if error.code() == MF_E_ATTRIBUTENOTFOUND => return Ok(None),
		Err(error) => return Err(win("read the display aperture")(error)),
	}
	if size as usize != expected {
		return Err(Error::Driver("decoder reported a malformed display aperture"));
	}
	if area.OffsetX.fract != 0 || area.OffsetY.fract != 0 {
		return Err(Error::Unsupported("fractional picture offset"));
	}
	Ok(Some((
		area.OffsetX.value.into(),
		area.OffsetY.value.into(),
		area.Area.cx.into(),
		area.Area.cy.into(),
	)))
}
