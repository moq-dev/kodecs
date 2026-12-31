use crate::{Error, I420, Nv12, Packed, Plane, Size, api};

/// Pixel-centred convolution. The footprint grows with the reduction, so that no source sample is skipped, and is cut off at
/// the borders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Filter {
	/// A triangle that reaches one sample, or one output pixel if that is larger.
	Bilinear,
	/// Keys' cubic with a = -1/2, which is sharper and reaches twice as far.
	CatmullRom,
}

/// For each output sample along an axis, the first source sample and the weights of `taps` from there on.
#[derive(Clone, Debug)]
struct Axis {
	taps: usize,
	starts: Vec<u32>,
	weights: Vec<i16>,
}

/// Make `buffer` at least `len` long.
pub(crate) fn grow<T: Clone + Default>(buffer: &mut Vec<T>, len: usize) -> Result<(), Error> {
	let more = len.saturating_sub(buffer.len());
	if more > 0 {
		buffer.try_reserve_exact(more).map_err(|_| Error::Memory)?;
		buffer.resize(len, T::default());
	}
	Ok(())
}

impl Axis {
	fn new(src: usize, dst: usize, filter: Filter) -> Result<Self, Error> {
		let is_cubic = filter == Filter::CatmullRom;
		let taps = api::count_taps(src, dst, is_cubic);
		let (mut starts, mut weights) = (Vec::new(), Vec::new());
		grow(&mut starts, dst)?;
		grow(&mut weights, dst.checked_mul(taps).ok_or(Error::Dimensions)?)?;
		api::weigh(src, dst, is_cubic, taps, &mut starts, &mut weights);
		Ok(Self { taps, starts, weights })
	}
}

/// Rows in each step of both passes.
const ROWS: usize = 16;

#[derive(Clone, Debug, Default)]
struct Scratch {
	/// Sixteen rows after the vertical pass, and the same on their side.
	band: Vec<i16>,
	on_side: Vec<i16>,
	rows: Vec<u8>,
}

/// Sums in a row of the band, and bytes in a row of the output, both in whole vectors.
fn padded(src: Size, dst: Size, channels: usize) -> (usize, usize) {
	(
		(src.width * channels).next_multiple_of(32),
		(dst.width * channels).next_multiple_of(ROWS),
	)
}

impl Scratch {
	/// Only ever grow, so a scaler allocates nothing once it has done each kind of image.
	fn reserve(&mut self, src: Size, dst: Size, channels: usize) -> Result<(), Error> {
		let (columns, room) = padded(src, dst, channels);
		grow(&mut self.band, ROWS * columns)?;
		grow(&mut self.on_side, ROWS * columns)?;
		grow(&mut self.rows, ROWS * room)
	}
}

#[derive(Clone, Debug)]
struct Resample {
	src: Size,
	dst: Size,
	x: Axis,
	y: Axis,
}

impl Resample {
	fn new(src: Size, dst: Size, filter: Filter) -> Result<Self, Error> {
		Ok(Self {
			src,
			dst,
			x: Axis::new(src.width, dst.width, filter)?,
			y: Axis::new(src.height, dst.height, filter)?,
		})
	}

	/// `scratch` must have been reserved for planes at least this wide.
	fn run(&self, src: Plane<&[u8]>, dst: Plane<&mut [u8]>, channels: usize, scratch: &mut Scratch) {
		let (width, out) = (self.src.width * channels, self.dst.width * channels);
		let (columns, room) = padded(self.src, self.dst, channels);
		let band = &mut scratch.band[..ROWS * columns];
		let on_side = &mut scratch.on_side[..ROWS * columns];
		let rows = &mut scratch.rows[..ROWS * room];
		let steps = self
			.y
			.starts
			.chunks(ROWS)
			.zip(self.y.weights.chunks(ROWS * self.y.taps));
		let mut dst_rows = dst.data.chunks_mut(dst.stride);
		for (starts, weights) in steps {
			api::vertical(src.data, src.stride, width, starts, weights, self.y.taps, columns, band);
			api::horizontal(
				band,
				on_side,
				columns,
				channels,
				&self.x.starts,
				&self.x.weights,
				self.x.taps,
				room,
				rows,
			);
			for (to, from) in dst_rows.by_ref().zip(rows.chunks_exact(room)).take(starts.len()) {
				to[..out].copy_from_slice(&from[..out]);
			}
		}
	}
}

/// The longest side of an AV1 frame, whose sizes less one take 16 bits, and no other codec here has a longer one. An axis has
/// at most about five weights for each sample of its longer side, and scratch is sixteen rows, so this bounds a scaler to
/// tens of megabytes.
const MAX_SIDE: usize = 1 << 16;

fn validate_size(size: Size, even: bool) -> Result<(), Error> {
	if [size.width, size.height].iter().any(|n| !(1..=MAX_SIDE).contains(n))
		|| (even && (!size.width.is_multiple_of(2) || !size.height.is_multiple_of(2)))
	{
		return Err(Error::Dimensions);
	}
	Ok(())
}

/// Resizes 4:2:0 images from one even size to another.
#[derive(Clone, Debug)]
pub struct YuvScaler {
	full: Resample,
	half: Resample,
	scratch: Scratch,
}

impl YuvScaler {
	/// Compute the weights and allocate scratch. Both sides must be nonzero, even, and no larger than 65536.
	pub fn new(src: Size, dst: Size, filter: Filter) -> Result<Self, Error> {
		validate_size(src, true)?;
		validate_size(dst, true)?;
		let half = |size: Size| Size {
			width: size.width / 2,
			height: size.height / 2,
		};
		// A row of NV12 chroma is as wide as one of luma, and one of I420 chroma is narrower.
		let mut scratch = Scratch::default();
		scratch.reserve(src, dst, 1)?;
		Ok(Self {
			full: Resample::new(src, dst, filter)?,
			half: Resample::new(half(src), half(dst), filter)?,
			scratch,
		})
	}

	/// Resize I420 to I420.
	///
	/// ```compile_fail,E0308
	/// # use kodecs_yuv::{I420, Nv12, Plane, Size, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = I420 { y: Plane { data: &[][..], stride: 2 }, cb: Plane { data: &[][..], stride: 1 }, cr: Plane { data: &[][..], stride: 1 } };
	/// let output = Nv12 { y: Plane { data: &mut [][..], stride: 2 }, uv: Plane { data: &mut [][..], stride: 2 } };
	/// scaler.scale_i420(image, output);
	/// ```
	///
	/// ```
	/// # use kodecs_yuv::{I420, Plane, Size, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = I420 { y: Plane { data: &[][..], stride: 2 }, cb: Plane { data: &[][..], stride: 1 }, cr: Plane { data: &[][..], stride: 1 } };
	/// let output = I420 { y: Plane { data: &mut [][..], stride: 2 }, cb: Plane { data: &mut [][..], stride: 1 }, cr: Plane { data: &mut [][..], stride: 1 } };
	/// let _ = scaler.scale_i420(image, output);
	/// ```
	pub fn scale_i420(&mut self, src: I420<&[u8]>, dst: I420<&mut [u8]>) -> Result<(), Error> {
		src.check(self.full.src)?;
		dst.check(self.full.dst)?;
		let (full, half, scratch) = (&self.full, &self.half, &mut self.scratch);
		full.run(src.y, dst.y, 1, scratch);
		half.run(src.cb, dst.cb, 1, scratch);
		half.run(src.cr, dst.cr, 1, scratch);
		Ok(())
	}

	/// Resize NV12 to NV12.
	///
	/// ```compile_fail,E0308
	/// # use kodecs_yuv::{Nv12, Plane, Size, Yuyv, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = Nv12 { y: Plane { data: &[][..], stride: 2 }, uv: Plane { data: &[][..], stride: 2 } };
	/// let output = Yuyv { plane: Plane { data: &mut [][..], stride: 4 } };
	/// scaler.scale_nv12(image, output);
	/// ```
	///
	/// ```
	/// # use kodecs_yuv::{Nv12, Plane, Size, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = Nv12 { y: Plane { data: &[][..], stride: 2 }, uv: Plane { data: &[][..], stride: 2 } };
	/// let output = Nv12 { y: Plane { data: &mut [][..], stride: 2 }, uv: Plane { data: &mut [][..], stride: 2 } };
	/// let _ = scaler.scale_nv12(image, output);
	/// ```
	pub fn scale_nv12(&mut self, src: Nv12<&[u8]>, dst: Nv12<&mut [u8]>) -> Result<(), Error> {
		src.check(self.full.src)?;
		dst.check(self.full.dst)?;
		let (full, half, scratch) = (&self.full, &self.half, &mut self.scratch);
		full.run(src.y, dst.y, 1, scratch);
		half.run(src.uv, dst.uv, 2, scratch);
		Ok(())
	}
}

/// Resizes packed RGB pixels from any nonzero size to another.
#[derive(Clone, Debug)]
pub struct PackedScaler {
	full: Resample,
	scratch: Scratch,
}

impl PackedScaler {
	/// Compute the weights. No side may be zero or above 65536.
	pub fn new(src: Size, dst: Size, filter: Filter) -> Result<Self, Error> {
		validate_size(src, false)?;
		validate_size(dst, false)?;
		Ok(Self {
			full: Resample::new(src, dst, filter)?,
			scratch: Scratch::default(),
		})
	}

	/// Resize packed pixels. Each channel is filtered by itself, so colour behind partly transparent alpha has to be premultiplied.
	pub fn scale(&mut self, src: Plane<&[u8]>, dst: Plane<&mut [u8]>, layout: Packed) -> Result<(), Error> {
		src.check(self.full.src, layout.bytes())?;
		dst.check(self.full.dst, layout.bytes())?;
		self.scratch.reserve(self.full.src, self.full.dst, layout.bytes())?;
		self.full.run(src, dst, layout.bytes(), &mut self.scratch);
		Ok(())
	}
}
