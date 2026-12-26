//! Video post-processing: the `VAEntrypointVideoProc` pipeline.
//!
//! The one operation is a blit from one surface into another, which the video
//! processor stretches to fit the destination and converts to the destination's
//! format on the way. That covers three jobs without the pixels leaving the GPU:
//!
//! - Scaling: blit into a smaller or larger surface. [`Processor::resize`]
//!   blits into NV12 surfaces it recycles per size and exports the result.
//! - Color conversion: blit a packed RGB or YUYV surface into an NV12 one, the
//!   format an encoder takes. [`Processor::blit`] takes the YUV space to write.
//! - Re-tiling: blit into a surface the driver allocated for itself, which
//!   rewrites the pixels into whatever tiling it prefers. That is how a DMA-BUF
//!   carrying a format modifier some other API refuses to import becomes one it
//!   accepts.
//!
//! ```no_run
//! # fn example(buffer: kodecs_vaapi::dmabuf::DmaBuf) -> anyhow::Result<()> {
//! use kodecs_vaapi::vpp::Processor;
//!
//! let processor = Processor::new("/dev/dri/renderD128")?;
//! let input = processor.import(buffer)?;
//! let scaled = processor.resize(&input, (1280, 720), None, None)?;
//! for object in scaled.objects() {
//!     println!("{:?} with modifier {:#x}", object.fd, object.modifier);
//! }
//! # Ok(())
//! # }
//! ```

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use crate::decode::ExportedFrame;
use crate::dmabuf::DmaBuf;
use crate::pool::SurfacePool;
use crate::{
	bindings, BufferType, Color, Config as VaConfig, Context, Display, Error, Picture, ProcColorProperties,
	ProcPipelineParameterBuffer, Surface, SurfaceMemoryDescriptor, UsageHint, VAConfigAttrib, VAConfigAttribType,
	VAEntrypoint, VAProfile,
};

/// ITU-T H.273 code points for an explicitly described side of a blit.
const PRIMARIES_BT709: u8 = 1;
const TRANSFER_BT709: u8 = 1;
const MATRIX_RGB_IDENTITY: u8 = 0;
const MATRIX_UNSPECIFIED: u8 = 2;
const CHROMA_SITING_420_LEFT: u8 =
	(bindings::VA_CHROMA_SITING_HORIZONTAL_LEFT | bindings::VA_CHROMA_SITING_VERTICAL_CENTER) as u8;

/// Checks that `display`'s driver offers video post-processing, which is what [`Processor`] needs of a render node.
///
/// # Errors
///
/// Fails when the driver has no `VAEntrypointVideoProc`, or cannot be asked.
pub fn probe(display: &Display) -> anyhow::Result<()> {
	Ok(check(display)?)
}

/// Does [`probe`], refusing a driver without the entrypoint and failing on one that cannot be asked.
fn check(display: &Display) -> Result<(), Error> {
	let offered = match display.query_config_entrypoints(VAProfile::VAProfileNone) {
		Ok(entrypoints) => entrypoints.contains(&VAEntrypoint::VAEntrypointVideoProc),
		// How iHD says that a profile has no entrypoints at all.
		Err(e) if e.va_status() as u32 == bindings::VA_STATUS_ERROR_UNSUPPORTED_PROFILE => false,
		Err(e) => {
			return Err(Error::Failed(anyhow::anyhow!(
				"query video processing entrypoints: {e:?}"
			)))
		}
	};
	match offered {
		true => Ok(()),
		false => Err(Error::Refused(anyhow::anyhow!(
			"the driver has no video post-processing entrypoint"
		))),
	}
}

/// A video post-processor on one device.
///
/// Holds the display, the VPP configuration, and for the last 8 destination
/// sizes used a processing context and the surface [`resize`](Self::resize)
/// writes into, which are what cost something to build. A caller converting
/// every frame of a stream, or of a few renditions, pays for each once, and a
/// source that keeps changing size holds no more than that.
pub struct Processor {
	display: Display,
	/// How the driver reads a named color space; see [`Colors`].
	colors: Colors,
	/// The sizes in use, at most [`MAX_SIZES`], the last used at the end.
	// Drop order: the contexts before the config they were created from.
	destinations: RefCell<Vec<Destination>>,
	config: VaConfig,
}

impl Processor {
	/// Opens `device` and configures it for video post-processing.
	///
	/// `device` is a DRM render node, e.g. `/dev/dri/renderD128`. Pick the one
	/// matching the device that will consume the result: the blit only stays on
	/// the GPU when both ends are the same device.
	pub fn new<P: AsRef<Path>>(device: P) -> anyhow::Result<Self> {
		let device = device.as_ref();
		let display =
			Display::open_drm_display(device).map_err(|e| anyhow::anyhow!("open DRM display {device:?}: {e}"))?;
		Ok(Self::with_display(display)?)
	}

	/// Opens the first device whose driver can post-process, if any.
	///
	/// Mirrors [`Display::open`], and is what a caller with no opinion about
	/// which GPU should use. A machine with more than one wants
	/// [`Processor::new`] instead.
	pub fn open() -> anyhow::Result<Self> {
		let (_, display) =
			crate::display::open_first(probe).map_err(|e| e.context("find a render node that post-processes video"))?;
		Ok(Self::with_display(display)?)
	}

	/// Configures an already open display for video post-processing.
	///
	/// The encoder shares its own, since a surface belongs to the display that created it.
	///
	/// # Errors
	///
	/// [`Error::Refused`] when the device has no `VAEntrypointVideoProc`, and
	/// [`Error::Failed`] when it has one that does not open.
	pub(crate) fn with_display(display: Display) -> Result<Self, Error> {
		check(&display)?;
		let mut attrs = [VAConfigAttrib {
			type_: VAConfigAttribType::VAConfigAttribRTFormat,
			value: 0,
		}];
		display
			.get_config_attributes(
				VAProfile::VAProfileNone,
				VAEntrypoint::VAEntrypointVideoProc,
				&mut attrs,
			)
			.map_err(|e| Error::Failed(anyhow::anyhow!("query VPP config attributes: {e:?}")))?;

		let config = display
			.create_config(
				attrs.to_vec(),
				VAProfile::VAProfileNone,
				VAEntrypoint::VAEntrypointVideoProc,
			)
			.map_err(|e| Error::Failed(anyhow::anyhow!("create VPP config: {e:?}")))?;

		// Mesa's VA frontend serves every Gallium driver, radeonsi included.
		let colors = match display.query_vendor_string() {
			Ok(vendor) if vendor.starts_with("Mesa Gallium driver") => Colors::Explicit,
			_ => Colors::Standard,
		};
		Ok(Self {
			display,
			colors,
			destinations: RefCell::new(Vec::new()),
			config,
		})
	}

	/// Returns the display this processor runs on, to create the surfaces [`blit`](Self::blit) takes.
	pub fn display(&self) -> &Display {
		&self.display
	}

	/// Imports an exported DMA-BUF as a surface on this processor's display, without copying it.
	///
	/// The returned surface owns `buffer`, so the descriptor stays open exactly
	/// as long as the surface referring to it.
	///
	/// # Errors
	///
	/// See [`DmaBuf::import`].
	pub fn import(&self, buffer: DmaBuf) -> anyhow::Result<Surface<DmaBuf>> {
		buffer.import(&self.display, Some(UsageHint::USAGE_HINT_VPP_READ))
	}

	/// Blits `input` into `output`, scaling to the size of `output` and converting to its format.
	///
	/// `input_color` and `output_color` name the YUV space on each side. Leave
	/// the input side `None` for RGB. Set the output side to the space a YUV
	/// destination should be written in. Leave both sides `None` to re-tile
	/// or scale without specifying a color conversion. Returns once the
	/// destination holds the result.
	///
	/// # Errors
	///
	/// Fails when either surface belongs to another display, when converting
	/// P010 to a lower bit depth without an explicit SDR `input_color`, or
	/// when the driver refuses the format pair or scale.
	pub fn blit<D, E>(
		&self,
		input: &Surface<D>,
		output: &Surface<E>,
		input_color: Option<Color>,
		output_color: Option<Color>,
	) -> anyhow::Result<()>
	where
		D: SurfaceMemoryDescriptor,
		E: SurfaceMemoryDescriptor,
	{
		Ok(self.convert(input, output, input_color, output_color)?)
	}

	/// Does [`blit`](Self::blit), telling an input the driver refuses from a blit that failed.
	pub(crate) fn convert<D, E>(
		&self,
		input: &Surface<D>,
		output: &Surface<E>,
		input_color: Option<Color>,
		output_color: Option<Color>,
	) -> Result<(), Error>
	where
		D: SurfaceMemoryDescriptor,
		E: SurfaceMemoryDescriptor,
	{
		// A surface id means something only on the display that made it, and
		// the driver would read another display's id as one of its own.
		if !input.display().ptr_eq(&self.display) || !output.display().ptr_eq(&self.display) {
			return Err(Error::Failed(anyhow::anyhow!(
				"a VPP blit between surfaces of another display"
			)));
		}
		if input.rt_format == bindings::VA_RT_FORMAT_YUV420_10
			&& output.rt_format != bindings::VA_RT_FORMAT_YUV420_10
			&& input_color.is_none()
		{
			return Err(Error::Refused(anyhow::anyhow!(
				"untagged P010 input has no declared SDR color"
			)));
		}
		let size = output.size();
		let context = self
			.destination(size, |destination| Rc::clone(&destination.context))
			.map_err(Error::Failed)?;
		let parameters = pipeline(input, output.rt_format, self.colors, input_color, output_color);
		let result = run_blit(&context, output, parameters);
		if result.is_err() {
			// A picture that failed half way can leave the context mid-picture,
			// so the next blit of this size starts on a fresh one.
			self.destinations.borrow_mut().retain(|kept| kept.size != size);
		}
		result
	}

	/// Scales `input` to `width` by `height` and converts it to NV12, returning the result exported.
	///
	/// The output comes from a pool per size, so a stream of frames costs no
	/// allocation per frame: once the returned frame drops, its surface is the
	/// next one written at that size. A frame still held is never written over;
	/// the next resize allocates another surface instead. At most one free
	/// surface is kept for each of the last 8 sizes used, and any other is
	/// destroyed once its frame drops. See
	/// [`blit`](Self::blit) for the colors.
	///
	/// The frame's timestamp is zero, for the caller to set.
	///
	/// # Errors
	///
	/// [`Error::Refused`] for untagged P010 or when the driver refuses to convert or scale `input`.
	/// [`Error::Failed`] when the destination cannot be allocated or exported,
	/// when `input` belongs to another display, and when the blit does not finish.
	/// An error from [`import`](Self::import) is a refusal too.
	pub fn resize<D: SurfaceMemoryDescriptor>(
		&self,
		input: &Surface<D>,
		size: (u32, u32),
		input_color: Option<Color>,
		output_color: Option<Color>,
	) -> Result<ExportedFrame, Error> {
		let output = self
			.destination(size, |destination| destination.outputs.alloc())
			.flatten()
			.map_err(Error::Failed)?;
		self.convert(input, output.get(), input_color, output_color)?;
		ExportedFrame::export(Arc::new(output), 0, size).map_err(|e| Error::Failed(e.into()))
	}

	/// Runs `use_destination` on what is kept for `size`, building it on first use in place of the
	/// size unused the longest once [`MAX_SIZES`] are kept.
	fn destination<T>(&self, size: (u32, u32), use_destination: impl FnOnce(&Destination) -> T) -> anyhow::Result<T> {
		let mut destinations = self.destinations.borrow_mut();
		let destination = match destinations.iter().position(|kept| kept.size == size) {
			Some(index) => destinations.remove(index),
			None => {
				let destination = Destination::new(&self.display, &self.config, size)?;
				if destinations.len() == MAX_SIZES {
					destinations.remove(0);
				}
				destination
			}
		};
		destinations.push(destination);
		Ok(use_destination(destinations.last().expect("pushed above")))
	}
}

/// The most destination sizes a [`Processor`] keeps ready.
///
/// Enough for every size of a full adaptive ladder: the one in Apple's HLS Authoring
/// Specification has nine rungs, some sharing a size. A caller cycling through more still works,
/// building a context and a surface for each.
const MAX_SIZES: usize = 8;

/// What a [`Processor`] keeps for one destination size.
struct Destination {
	size: (u32, u32),
	context: Rc<Context>,
	/// The NV12 surfaces [`Processor::resize`] writes into. Empty until it does.
	outputs: SurfacePool,
}

impl Destination {
	fn new(display: &Display, config: &VaConfig, (width, height): (u32, u32)) -> anyhow::Result<Self> {
		// No render targets: a VPP context takes its destination per picture, and
		// binding it to one surface would make every other destination a rebuild.
		let context = display
			.create_context::<()>(config, width, height, None, true)
			.map_err(|e| anyhow::anyhow!("create a {width}x{height} VPP context: {e:?}"))?;
		let hint = UsageHint::USAGE_HINT_VPP_WRITE | UsageHint::USAGE_HINT_EXPORT;
		Ok(Self {
			size: (width, height),
			context,
			outputs: SurfacePool::new(display, (width, height), hint, 1),
		})
	}
}

/// Runs one blit on `context` and waits for it to finish.
///
/// Drivers read the input and what is asked of it in `vaRenderPicture` (Mesa)
/// or `vaEndPicture` (iHD), so those two refusing is a refusal of the input.
fn run_blit<E: SurfaceMemoryDescriptor>(
	context: &Rc<Context>,
	output: &Surface<E>,
	parameters: ProcPipelineParameterBuffer,
) -> Result<(), Error> {
	let buffer = context
		.create_buffer(BufferType::ProcPipelineParameter(parameters))
		.map_err(|e| Error::Failed(anyhow::anyhow!("create VPP pipeline buffer: {e:?}")))?;

	let mut picture = Picture::new(Rc::clone(context), output);
	picture.add_buffer(buffer);
	picture
		.begin()
		.map_err(|e| Error::Failed(anyhow::anyhow!("vaBeginPicture: {e:?}")))?
		.render()
		.map_err(|e| Error::Refused(anyhow::anyhow!("vaRenderPicture: {e:?}")))?
		.end()
		.map_err(|e| Error::Refused(anyhow::anyhow!("vaEndPicture: {e:?}")))?
		.sync()
		.map_err(|(e, _)| Error::Failed(anyhow::anyhow!("vaSyncSurface: {e:?}")))?;
	Ok(())
}

/// How a driver's video processor reads a named color space.
///
/// A [`Color`] is a matrix and a range and nothing more, as every other
/// conversion in the stack is, so a blit has to change those two alone. A
/// named standard asks iHD for exactly that. Mesa takes the BT.601 standard to
/// mean SMPTE 170M primaries and transfer as well, and gamut-maps red and green
/// by up to 10 code values, so it is given each side explicitly with the same
/// primaries and transfer on both. iHD reads an explicit side by its primaries
/// alone, which is why the two cannot share one form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Colors {
	Standard,
	Explicit,
}

/// Stretch the visible picture across the destination. Only a named conversion
/// or an RGB input needs explicit color properties on Mesa.
fn pipeline<D: SurfaceMemoryDescriptor>(
	input: &Surface<D>,
	output_format: u32,
	colors: Colors,
	input_color: Option<Color>,
	output_color: Option<Color>,
) -> ProcPipelineParameterBuffer {
	let named = input_color.is_some() || output_color.is_some() || input.rt_format == bindings::VA_RT_FORMAT_RGB32;
	let side = |format, color: Option<Color>| {
		let siting = match format {
			bindings::VA_RT_FORMAT_YUV420 | bindings::VA_RT_FORMAT_YUV420_10 => CHROMA_SITING_420_LEFT,
			_ => 0,
		};
		match (colors, color) {
			(Colors::Explicit, _) if named => {
				let (range, matrix) = if format == bindings::VA_RT_FORMAT_RGB32 {
					(bindings::VA_SOURCE_RANGE_FULL as u8, MATRIX_RGB_IDENTITY)
				} else {
					color.map_or((0, MATRIX_UNSPECIFIED), |color| (color.va_range(), color.vui().2))
				};
				(
					bindings::_VAProcColorStandardType_VAProcColorStandardExplicit as u8,
					ProcColorProperties::new(siting, range, PRIMARIES_BT709, TRANSFER_BT709, matrix),
				)
			}
			(_, Some(color)) => (
				color.va_standard(),
				ProcColorProperties::new(siting, color.va_range(), 0, 0, 0),
			),
			(_, None) => (0, ProcColorProperties::default()),
		}
	};
	let (input_standard, input_properties) = side(input.rt_format, input_color);
	let (output_standard, output_properties) = side(output_format, output_color);
	ProcPipelineParameterBuffer::new(
		input.id(),
		input_standard,
		output_standard,
		input_properties,
		output_properties,
	)
}

#[cfg(test)]
mod test;
