mod order;
use order::Order;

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
struct Axis<T> {
	taps: usize,
	starts: Vec<u32>,
	weights: Vec<T>,
}

fn reserve<T>(buffer: &mut Vec<T>, len: usize) -> Result<(), Error> {
	buffer
		.try_reserve_exact(len.saturating_sub(buffer.len()))
		.map_err(|_| Error::Memory)
}

/// Make `buffer` at least `len` long.
pub(crate) fn grow<T: Clone + Default>(buffer: &mut Vec<T>, len: usize) -> Result<(), Error> {
	reserve(buffer, len)?;
	buffer.resize(len.max(buffer.len()), T::default());
	Ok(())
}

impl Axis<i32> {
	fn new(src: usize, dst: usize, cubic: bool, taps: usize, wide: bool) -> Result<(Self, u32), Error> {
		let (mut starts, mut weights) = (Vec::new(), Vec::new());
		grow(&mut starts, dst)?;
		grow(&mut weights, dst.checked_mul(taps).ok_or(Error::Dimensions)?)?;
		let error = api::weigh(src, dst, cubic, taps, &mut starts, &mut weights, wide);
		Ok((Self { taps, starts, weights }, error))
	}

	fn narrow(self) -> Result<Axis<i16>, Error> {
		let mut weights = Vec::new();
		grow(&mut weights, self.weights.len())?;
		for (to, from) in weights.iter_mut().zip(self.weights) {
			*to = from as i16;
		}
		Ok(Axis {
			taps: self.taps,
			starts: self.starts,
			weights,
		})
	}

	fn windows(&self) -> impl Iterator<Item = (usize, &[i32])> {
		self.starts
			.iter()
			.map(|&s| s as usize)
			.zip(self.weights.chunks_exact(self.taps))
	}
}

const ROWS: usize = 16;

#[derive(Clone, Debug, Default)]
struct Scratch {
	/// Sixteen rows for the SIMD passes, or just one line for the wide passes.
	band: Vec<i16>,
	on_side: Vec<i16>,
	rows: Vec<u8>,
}

impl Scratch {
	fn bands(&mut self, sums: usize, bytes: usize) -> Result<(), Error> {
		// Grow all three before changing any length. A failed layout change leaves
		// the previous scratch usable and no destination bytes have been touched.
		reserve(&mut self.band, sums)?;
		reserve(&mut self.on_side, sums)?;
		reserve(&mut self.rows, bytes)?;
		self.band.resize(sums.max(self.band.len()), 0);
		self.on_side.resize(sums.max(self.on_side.len()), 0);
		self.rows.resize(bytes.max(self.rows.len()), 0);
		Ok(())
	}
}

/// Sums in a row of the band, and bytes in a row of the output, both in whole vectors.
fn padded(src: Size, dst: Size, channels: usize) -> (usize, usize) {
	(
		(src.width * channels).next_multiple_of(32),
		(dst.width * channels).next_multiple_of(ROWS),
	)
}

#[derive(Clone, Debug)]
enum Passes {
	Bands { x: Axis<i16>, y: Axis<i16> },
	Lines(Lines),
}

#[derive(Clone, Debug)]
struct Lines {
	first: Axis<i32>,
	second: Axis<i32>,
	horizontal: bool,
	len: usize,
}

#[derive(Clone, Debug)]
struct Resample {
	src: Size,
	dst: Size,
	passes: Passes,
}

impl Resample {
	fn new(src: Size, dst: Size, filter: Filter) -> Result<Self, Error> {
		let cubic = filter == Filter::CatmullRom;
		let tx = api::count_taps(src.width, dst.width, cubic);
		let ty = api::count_taps(src.height, dst.height, cubic);
		let mut order = Order::choose(src, dst, tx, ty, true);
		let weigh = |wide| -> Result<_, Error> {
			let (x, ex) = Axis::new(src.width, dst.width, cubic, tx, wide)?;
			let (y, ey) = Axis::new(src.height, dst.height, cubic, ty, wide)?;
			Ok((x, y, u64::from(ex) + u64::from(ey)))
		};
		let (mut x, mut y, error) = weigh(order != Order::Bands)?;
		// Each axis has zero total weight error, so centre the bytes on 127.5.
		// Bound the other filter's absolute sum by 1 for bilinear and 2 for cubic.
		// Include half a Q6 unit of intermediate rounding before the second filter.
		let gain = if cubic { 2 } else { 1 };
		if order == Order::Bands && gain * (255 * error + (1 << 20)) >= 2 << 26 {
			order = Order::choose(src, dst, tx, ty, false);
			(x, y, _) = weigh(true)?;
		}
		let passes = match order {
			Order::Bands => Passes::Bands {
				x: x.narrow()?,
				y: y.narrow()?,
			},
			Order::Horizontal => Passes::Lines(Lines {
				first: x,
				second: y,
				horizontal: true,
				len: src.height,
			}),
			Order::Vertical => Passes::Lines(Lines {
				first: y,
				second: x,
				horizontal: false,
				len: src.width,
			}),
		};
		Ok(Self { src, dst, passes })
	}

	/// Each allocation is bounded by 16 * MAX_SIDE * 4 elements, even on wasm32.
	fn reserve(&self, scratch: &mut Scratch, channels: usize) -> Result<(), Error> {
		match &self.passes {
			Passes::Bands { .. } => {
				let (columns, room) = padded(self.src, self.dst, channels);
				scratch.bands(ROWS * columns, ROWS * room)
			}
			Passes::Lines(lines) => grow(&mut scratch.band, lines.len),
		}
	}

	fn run(&self, src: Plane<&[u8]>, dst: Plane<&mut [u8]>, channels: usize, scratch: &mut Scratch) {
		let (x, y) = match &self.passes {
			Passes::Bands { x, y } => (x, y),
			Passes::Lines(lines) => return lines.run(src, dst, channels, &mut scratch.band[..lines.len]),
		};
		let (width, out) = (self.src.width * channels, self.dst.width * channels);
		let (columns, room) = padded(self.src, self.dst, channels);
		let band = &mut scratch.band[..ROWS * columns];
		let on_side = &mut scratch.on_side[..ROWS * columns];
		let rows = &mut scratch.rows[..ROWS * room];
		let steps = y.starts.chunks(ROWS).zip(y.weights.chunks(ROWS * y.taps));
		let mut dst_rows = dst.data.chunks_mut(dst.stride);
		for (starts, weights) in steps {
			api::vertical(src.data, src.stride, width, starts, weights, y.taps, columns, band);
			api::horizontal(
				band, on_side, columns, channels, &x.starts, &x.weights, x.taps, room, rows,
			);
			for (to, from) in dst_rows.by_ref().zip(rows.chunks_exact(room)).take(starts.len()) {
				to[..out].copy_from_slice(&from[..out]);
			}
		}
	}
}

impl Lines {
	/// Walk one channel at a time. Swapping the pixel and row strides turns columns into rows.
	fn run(&self, src: Plane<&[u8]>, dst: Plane<&mut [u8]>, channels: usize, line: &mut [i16]) {
		let (step, across, out_step, out_across) = if self.horizontal {
			(channels, src.stride, channels, dst.stride)
		} else {
			(src.stride, channels, dst.stride, channels)
		};
		for (at, (start, weights)) in self.first.windows().enumerate() {
			for channel in 0..channels {
				let from = &src.data[start * step + channel..];
				for (i, sample) in line.iter_mut().enumerate() {
					*sample = api::first(&from[i * across..], step, weights);
				}
				let to = &mut dst.data[at * out_step + channel..];
				for (i, (start, weights)) in self.second.windows().enumerate() {
					to[i * out_across] = api::second(&line[start..], weights);
				}
			}
		}
	}
}

/// The longest side of an AV1 frame, whose sizes less one take 16 bits, and no other codec here has a longer one. An axis has
/// at most about five weights for each sample of its longer side, and scratch is sixteen rows, so this bounds a scaler to
/// tens of megabytes.
const MAX_SIDE: usize = 1 << 16;
// Even a padded RGBA band fits in one allocation on wasm32. A single line needs at most MAX_SIDE sums.
const _: () = assert!(ROWS * (MAX_SIDE * 4).next_multiple_of(32) * size_of::<i16>() <= isize::MAX as usize);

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
		let full = Resample::new(src, dst, filter)?;
		let half = Resample::new(half(src), half(dst), filter)?;
		// Luma and chroma may use different passes. NV12 needs room for two channels.
		let mut scratch = Scratch::default();
		full.reserve(&mut scratch, 1)?;
		half.reserve(&mut scratch, 2)?;
		Ok(Self { full, half, scratch })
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
		self.full.reserve(&mut self.scratch, layout.bytes())?;
		self.full.run(src, dst, layout.bytes(), &mut self.scratch);
		Ok(())
	}
}

#[cfg(test)]
mod test;
