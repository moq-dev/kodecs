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
//! # fn example(buffer: kodecs_vaapi::dmabuf::DmaBuf) -> Result<(), kodecs_vaapi::vpp::Error> {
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

use std::cell::Cell;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use crate::decode::ExportedFrame;
use crate::dmabuf::{self, DmaBuf, Format};
use crate::pool::SurfacePool;
use crate::surface::SyncError;
use crate::{
	bindings, Color, Config as VaConfig, Context, Display, Picture, Surface, SurfaceMemoryDescriptor, UsageHint,
	VAConfigAttrib, VAConfigAttribType, VAEntrypoint, VAProfile,
};

/// Why the device cannot process an input. The caller may upload different pixels.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
	/// No video post-processing entrypoint.
	#[error("the driver has no video post-processing entrypoint")]
	Unavailable,
	/// The source cannot be imported.
	#[error("import DMA-BUF: {0}")]
	Import(#[source] dmabuf::Error),
	/// Lowering the bit depth would require guessing the input color.
	#[error("untagged P010 input has no declared SDR color")]
	UntaggedP010,
	/// The requested output size is incompatible with its format.
	#[error("invalid destination: {0}")]
	Dimensions(#[source] dmabuf::Error),
	/// The driver refused to render or finish the requested conversion.
	#[error("driver refused the blit: {0}")]
	Conversion(#[source] crate::VaError),
}

/// Failure to open, upload, convert or export a picture.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The device cannot process this input. Another layout may work.
	#[error("input refused: {0}")]
	Refused(#[from] Refusal),
	/// Opening the selected DRM node failed.
	#[error("open DRM display {0:?}: {1}")]
	Open(std::path::PathBuf, #[source] crate::OpenDrmDisplayError),
	/// None of the available devices passed the probe.
	#[error("{0}")]
	NoDevice(String),
	/// A VA operation failed.
	#[error("VA driver failure: {0}")]
	Driver(#[from] crate::VaError),
	/// A failed sync left the processor unusable.
	#[error("video processor session is poisoned")]
	Poisoned,
	/// A failed sync left this frame unusable.
	#[error("cannot reuse a retired VA surface")]
	Retired,
	/// The source belongs to another display.
	#[error("a VPP blit between surfaces of another display")]
	DisplayMismatch,
	/// The driver offers no matching upload format.
	#[error("driver has no {0:?} image format")]
	Unsupported(Format),
	/// The tightly packed input has the wrong length or overflows the address space.
	#[error("invalid {format:?} upload of {bytes} bytes at {size:?}")]
	InvalidUpload {
		format: Format,
		size: (u32, u32),
		bytes: usize,
	},
	/// Could not export the converted NV12 surface.
	#[error("export processed frame: {0}")]
	Export(#[from] crate::decode::ExportError),
	/// Could not export this frame as a single composed DMA-BUF.
	#[error("export DMA-BUF: {0}")]
	DmaBuf(#[from] dmabuf::Error),
	/// The driver exported a different layout than requested.
	#[error("expected {expected:?}, got DRM format {actual:#010x}")]
	FormatMismatch { expected: Format, actual: u32 },
}

/// A picture on one processor's display. Imported frames own their descriptors.
/// Keep the producer lease until all reads of an imported frame have completed.
pub struct Frame {
	surface: Surface<Option<DmaBuf>>,
	format: Format,
}

impl Frame {
	/// Visible width and height in pixels.
	pub fn size(&self) -> (u32, u32) {
		self.surface.size()
	}

	/// Pixel layout.
	pub fn format(&self) -> Format {
		self.format
	}

	/// Exports this picture as a single composed DMA-BUF, retaining the driver's pitches,
	/// offsets and modifier. Set [`DmaBuf::color`] when the color space is known.
	///
	/// ```compile_fail,E0382
	/// fn moved(frame: kodecs_vaapi::vpp::Frame) {
	///     let _ = frame.into_dmabuf();
	///     let _ = frame.size();
	/// }
	/// ```
	pub fn into_dmabuf(self) -> Result<DmaBuf, Error> {
		if self.surface.is_retired() {
			return Err(Error::Retired);
		}
		let (width, height) = self.size();
		let buffer = DmaBuf::from_prime_cropped(self.surface.export_prime()?, width, height)?;
		if buffer.drm_format != self.format.drm_format() {
			return Err(Error::FormatMismatch {
				expected: self.format,
				actual: buffer.drm_format,
			});
		}
		Ok(buffer)
	}
}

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
pub fn probe(display: &Display) -> Result<(), Error> {
	let entrypoints = display.query_config_entrypoints(VAProfile::VAProfileNone)?;
	if entrypoints.contains(&VAEntrypoint::VAEntrypointVideoProc) {
		Ok(())
	} else {
		Err(Refusal::Unavailable.into())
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
	dead: Cell<bool>,
	/// How the driver reads a named color space; see [`Colors`].
	colors: Colors,
	/// The sizes in use, at most [`MAX_SIZES`], the last used at the end.
	// Drop order: the contexts before the config they were created from.
	destinations: RefCell<Vec<Destination>>,
	config: Option<VaConfig>,
}

impl Processor {
	/// Opens `device` and configures it for video post-processing.
	///
	/// `device` is a DRM render node, e.g. `/dev/dri/renderD128`. Pick the one
	/// matching the device that will consume the result: the blit only stays on
	/// the GPU when both ends are the same device.
	pub fn new<P: AsRef<Path>>(device: P) -> Result<Self, Error> {
		let device = device.as_ref();
		let display = Display::open_drm_display(device).map_err(|e| Error::Open(device.to_owned(), e))?;
		Self::with_display(display)
	}

	/// Opens the first device whose driver can post-process, if any.
	///
	/// Mirrors [`Display::open`], and is what a caller with no opinion about
	/// which GPU should use. A machine with more than one wants
	/// [`Processor::new`] instead.
	pub fn open() -> Result<Self, Error> {
		let (_, display) = crate::display::open_first(probe).map_err(Error::NoDevice)?;
		Self::with_display(display)
	}

	/// Configures an already open display for video post-processing.
	///
	/// The encoder shares its own, since a surface belongs to the display that created it.
	///
	/// # Errors
	///
	/// [`Error::Refused`] when the device has no `VAEntrypointVideoProc`, and
	/// [`Error::Driver`] when it has one that does not open.
	pub fn with_display(display: Display) -> Result<Self, Error> {
		probe(&display)?;
		let mut attrs = [VAConfigAttrib {
			type_: VAConfigAttribType::VAConfigAttribRTFormat,
			value: 0,
		}];
		display.get_config_attributes(
			VAProfile::VAProfileNone,
			VAEntrypoint::VAEntrypointVideoProc,
			&mut attrs,
		)?;

		let config = display.create_config(
			attrs.to_vec(),
			VAProfile::VAProfileNone,
			VAEntrypoint::VAEntrypointVideoProc,
		)?;

		// Mesa's VA frontend serves every Gallium driver, radeonsi included.
		let colors = match display.query_vendor_string() {
			Ok(vendor) if vendor.starts_with("Mesa Gallium driver") => Colors::Explicit,
			_ => Colors::Standard,
		};
		Ok(Self {
			display,
			dead: Cell::new(false),
			colors,
			destinations: RefCell::new(Vec::new()),
			config: Some(config),
		})
	}

	/// Returns the display this processor runs on, for probing other capabilities.
	pub fn display(&self) -> &Display {
		&self.display
	}

	pub(crate) fn is_dead(&self) -> bool {
		self.dead.get()
	}

	/// Imports an exported DMA-BUF as a surface on this processor's display, without copying it.
	///
	/// The frame owns `buffer`. Wait for the producer's write fence before import
	/// and retain the producer lease until all consumers finish reading.
	///
	/// # Errors
	///
	/// [`Error::Refused`] for unsupported input layouts or a driver import refusal.
	pub fn import(&self, buffer: DmaBuf) -> Result<Frame, Error> {
		self.check_health()?;
		let format = buffer.format().map_err(Refusal::Import)?;
		let surface = buffer
			.import(&self.display, Some(UsageHint::USAGE_HINT_VPP_READ))
			.map_err(Refusal::Import)?;
		Ok(Frame { surface, format })
	}

	fn check_health(&self) -> Result<(), Error> {
		if self.dead.get() {
			return Err(Error::Poisoned);
		}
		Ok(())
	}

	fn allocate(&self, format: Format, (width, height): (u32, u32), usage: UsageHint) -> Result<Frame, Error> {
		self.check_health()?;
		dmabuf::validate_dimensions(format.drm_format(), width, height).map_err(Refusal::Dimensions)?;
		let surface = self.display.create_surface(
			format.target(),
			Some(format.fourcc()),
			width,
			height,
			Some(usage | UsageHint::USAGE_HINT_EXPORT),
			None,
		)?;
		Ok(Frame { surface, format })
	}

	/// Uploads tightly packed planes in format order and waits for the copy.
	/// For example, [`Format::Bgrx`] takes four bytes per pixel in B, G, R, X order.
	/// NV12 and I420 use the allocation hint a decoder uses for export.
	///
	/// ```no_run
	/// use kodecs_vaapi::{dmabuf::Format, vpp::Processor};
	/// # fn example() -> Result<(), kodecs_vaapi::vpp::Error> {
	/// let processor = Processor::open()?;
	/// let pixels = vec![0; 640 * 480 * 4];
	/// let frame = processor.upload(Format::Bgrx, (640, 480), &pixels)?;
	/// let buffer = frame.into_dmabuf()?;
	/// assert_eq!(buffer.drm_format, Format::Bgrx.drm_format());
	/// # Ok(())
	/// # }
	/// ```
	pub fn upload(&self, format: Format, size: (u32, u32), pixels: &[u8]) -> Result<Frame, Error> {
		self.check_health()?;
		let invalid = || Error::InvalidUpload {
			format,
			size,
			bytes: pixels.len(),
		};
		let planes = layout(format, size).ok_or_else(invalid)?;
		let bytes = planes.iter().try_fold(0usize, |total, &(width, rows)| {
			total.checked_add(width.checked_mul(rows)?)
		});
		if bytes != Some(pixels.len()) {
			return Err(invalid());
		}
		let image_format = self
			.display
			.query_image_formats()?
			.into_iter()
			.find(|image| image.fourcc == format.fourcc())
			.ok_or(Error::Unsupported(format))?;
		let hint = match format {
			Format::Nv12 | Format::I420 => UsageHint::USAGE_HINT_DECODER,
			_ => UsageHint::empty(),
		};
		let mut frame = self.allocate(format, size, hint)?;
		let mut image = crate::ImageMut::create_uninitialized(&mut frame.surface, image_format)?;
		let info = *image.image();
		let count = planes.iter().take_while(|(_, rows)| *rows != 0).count();
		if info.num_planes as usize != count || info.format.fourcc != format.fourcc() {
			return Err(Error::Unsupported(format));
		}
		let mut source = pixels;
		for (i, (width, rows)) in planes.into_iter().take(count).enumerate() {
			let (plane, rest) = source.split_at(width * rows);
			crate::image::fill_plane(
				image.as_mut(),
				info.offsets[i] as usize,
				info.pitches[i] as usize,
				plane,
				width,
				rows,
			)?;
			source = rest;
		}
		image.put()?;
		Ok(frame)
	}

	/// Converts or re-tiles a picture into a new exportable frame, scaling to `size`.
	/// Specify the YUV matrix and range on each side, leaving RGB sides unset.
	/// P010 requires an explicit SDR input color when reducing bit depth.
	/// Use [`Self::resize`] for pooled NV12 output.
	pub fn blit(
		&self,
		input: &Frame,
		format: Format,
		size: (u32, u32),
		input_color: Option<Color>,
		output_color: Option<Color>,
	) -> Result<Frame, Error> {
		let output = self.allocate(format, size, UsageHint::USAGE_HINT_VPP_WRITE)?;
		self.convert(&input.surface, &output.surface, input_color, output_color)?;
		Ok(output)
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
		self.check_health()?;
		if input.is_retired() || output.is_retired() {
			return Err(Error::Retired);
		}
		// A surface id means something only on the display that made it, and
		// the driver would read another display's id as one of its own.
		if !input.display().ptr_eq(&self.display) || !output.display().ptr_eq(&self.display) {
			return Err(Error::DisplayMismatch);
		}
		if input.rt_format == bindings::VA_RT_FORMAT_YUV420_10
			&& output.rt_format != bindings::VA_RT_FORMAT_YUV420_10
			&& input_color.is_none()
		{
			return Err(Refusal::UntaggedP010.into());
		}
		let size = output.size();
		let parameters = pipeline(input, output.rt_format, self.colors, input_color, output_color);
		let context = self.destination(size, |destination| Rc::clone(&destination.context))?;
		match run_blit(&context, output, parameters) {
			Ok(()) => Ok(()),
			Err(BlitError::Before(error)) => Err(Error::Driver(error)),
			Err(BlitError::MidPicture(error)) => {
				// Discard the context left mid-picture before another blit can use it.
				self.destinations.borrow_mut().retain(|kept| kept.size != size);
				Err(Refusal::Conversion(error).into())
			}
			Err(BlitError::Sync(sync)) => {
				if sync.ambiguous {
					input.retire();
					output.retire();
					self.dead.set(true);
				}
				Err(Error::Driver(sync.error))
			}
		}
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
	/// Other errors indicate a failed allocation, export, display mismatch or incomplete blit.
	pub fn resize(
		&self,
		input: &Frame,
		size: (u32, u32),
		input_color: Option<Color>,
		output_color: Option<Color>,
	) -> Result<ExportedFrame, Error> {
		self.check_health()?;
		dmabuf::validate_dimensions(Format::Nv12.drm_format(), size.0, size.1).map_err(Refusal::Dimensions)?;
		let output = self.destination(size, |destination| destination.outputs.alloc())??;
		if let Err(error) = self.convert(&input.surface, output.get(), input_color, output_color) {
			if self.dead.get() || output.get().is_retired() {
				std::mem::forget(output);
			}
			return Err(error);
		}
		ExportedFrame::export(Arc::new(output), 0, size).map_err(Error::Export)
	}

	/// Runs `use_destination` on what is kept for `size`, building it on first use in place of the
	/// size unused the longest once [`MAX_SIZES`] are kept.
	fn destination<T>(&self, size: (u32, u32), use_destination: impl FnOnce(&Destination) -> T) -> Result<T, Error> {
		let mut destinations = self.destinations.borrow_mut();
		let destination = match destinations.iter().position(|kept| kept.size == size) {
			Some(index) => destinations.remove(index),
			None => {
				let destination = Destination::new(
					&self.display,
					self.config.as_ref().expect("the processor owns its VA config"),
					size,
				)?;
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
	fn new(display: &Display, config: &VaConfig, (width, height): (u32, u32)) -> Result<Self, Error> {
		// No render targets: a VPP context takes its destination per picture, and
		// binding it to one surface would make every other destination a rebuild.
		let context = display.create_context::<()>(config, width, height, None, true)?;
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
	parameters: bindings::VAProcPipelineParameterBuffer,
) -> Result<(), BlitError> {
	let mut picture = Picture::new(Rc::clone(context), output);
	picture.add_param(&parameters).map_err(BlitError::Before)?;
	picture
		.begin()
		.map_err(BlitError::Before)?
		.render()
		.map_err(BlitError::MidPicture)?
		.end()
		.map_err(BlitError::MidPicture)?;
	output.sync_checked().map_err(BlitError::Sync)
}

enum BlitError {
	Before(crate::VaError),
	MidPicture(crate::VaError),
	Sync(SyncError),
}

/// Tightly packed (row bytes, row count) per plane, with unused trailing entries zeroed.
fn layout(format: Format, (width, height): (u32, u32)) -> Option<[(usize, usize); 3]> {
	dmabuf::validate_dimensions(format.drm_format(), width, height).ok()?;
	let (w, h) = (width as usize, height as usize);
	Some(match format {
		Format::Nv12 => [(w, h), (w, h / 2), (0, 0)],
		Format::P010 => [(w.checked_mul(2)?, h), (w.checked_mul(2)?, h / 2), (0, 0)],
		Format::I420 | Format::Yv12 => [(w, h), (w / 2, h / 2), (w / 2, h / 2)],
		Format::Yuyv if w.is_multiple_of(2) => [(w.checked_mul(2)?, h), (0, 0), (0, 0)],
		Format::Yuyv => return None,
		_ => [(w.checked_mul(4)?, h), (0, 0), (0, 0)],
	})
}

impl Drop for Processor {
	fn drop(&mut self) {
		if self.dead.get() {
			// Do not destroy contexts, surfaces, or the config while a failed
			// sync leaves DMA ownership uncertain.
			std::mem::forget(std::mem::take(self.destinations.get_mut()));
			if let Some(config) = self.config.take() {
				std::mem::forget(config);
			}
			std::mem::forget(self.display.clone());
		}
	}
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
) -> bindings::VAProcPipelineParameterBuffer {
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
					bindings::VAProcColorProperties {
						chroma_sample_location: siting,
						color_range: range,
						colour_primaries: PRIMARIES_BT709,
						transfer_characteristics: TRANSFER_BT709,
						matrix_coefficients: matrix,
						reserved: Default::default(),
					},
				)
			}
			(_, Some(color)) => (
				color.va_standard(),
				bindings::VAProcColorProperties {
					chroma_sample_location: siting,
					color_range: color.va_range(),
					colour_primaries: 0,
					transfer_characteristics: 0,
					matrix_coefficients: 0,
					reserved: Default::default(),
				},
			),
			(_, None) => (
				0,
				bindings::VAProcColorProperties {
					chroma_sample_location: 0,
					color_range: 0,
					colour_primaries: 0,
					transfer_characteristics: 0,
					matrix_coefficients: 0,
					reserved: Default::default(),
				},
			),
		}
	};
	let (input_standard, input_properties) = side(input.rt_format, input_color);
	let (output_standard, output_properties) = side(output_format, output_color);
	// libva copies the struct now, but the driver follows pointers at render
	// time. A whole-surface blit needs no regions, filters, or other pointers.
	bindings::VAProcPipelineParameterBuffer {
		surface: input.id(),
		surface_region: std::ptr::null(),
		surface_color_standard: input_standard as _,
		output_region: std::ptr::null(),
		output_background_color: 0,
		output_color_standard: output_standard as _,
		pipeline_flags: 0,
		filter_flags: 0,
		filters: std::ptr::null_mut(),
		num_filters: 0,
		forward_references: std::ptr::null_mut(),
		num_forward_references: 0,
		backward_references: std::ptr::null_mut(),
		num_backward_references: 0,
		rotation_state: 0,
		blend_state: std::ptr::null(),
		mirror_state: 0,
		additional_outputs: std::ptr::null_mut(),
		num_additional_outputs: 0,
		input_surface_flag: 0,
		output_surface_flag: 0,
		input_color_properties: input_properties,
		output_color_properties: output_properties,
		processing_mode: 0,
		output_hdr_metadata: std::ptr::null_mut(),
		va_reserved: Default::default(),
	}
}

#[cfg(test)]
mod test;
