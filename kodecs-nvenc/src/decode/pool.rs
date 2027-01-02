//! Idle hardware decoders kept for streams to reuse.

use core::ffi::c_int;
use std::{
	collections::VecDeque,
	fmt,
	num::NonZeroUsize,
	sync::{Arc, Mutex},
};

use cudarc::driver::CudaContext;

use super::{
	Codec, Config, Error,
	caps::{self, Coded},
	hardware::{Geometry, Hardware, Mode},
	state::deinterlace_mode,
};
use crate::{
	cuda::{self, Device, Size, lock},
	cuvid,
};

/// The surfaces a pooled decoder is created with, enough for the 16 reference pictures H.264 and
/// H.265 allow and those being decoded and copied out. A stream needing more gets its own decoder.
pub(super) const SURFACES: c_int = 20;

/// Whether decoders for `codec` are kept: [`SURFACES`] is not known to be enough for AV1.
pub(super) fn pools(codec: Codec) -> bool {
	matches!(codec, Codec::H264 | Codec::H265)
}

/// Idle H.264 and H.265 hardware decoders, shared by every clone, for
/// [`Config::pool`](super::Config::pool).
///
/// The driver creates one decoder at a time across every process on the GPU, so streams that start
/// together wait on each other. A stream with a pool takes an idle decoder when one fits, only
/// reconfiguring it, and gives its decoder back when it ends. A size change within the pool's
/// largest picture reconfigures the decoder too.
///
/// Every decoder of the pool, idle or not, holds 20 surfaces of the largest picture: over 60 MB at
/// 1920x1088. A stream only takes a decoder made for its own
/// [`Config::queue_depth`](super::Config::queue_depth). AV1 streams, and pictures past the largest, get a decoder of their own.
#[derive(Clone)]
pub struct Pool(Arc<Inner>);

struct Inner {
	max_idle: NonZeroUsize,
	max_size: Size,
	slots: Mutex<Slots<Hardware>>,
}

struct Slots<T> {
	/// Idle longest first.
	idle: VecDeque<T>,
	/// Decoders [`Pool::prewarm`] is creating, which will need room.
	opening: usize,
}

impl<T> Slots<T> {
	const fn new() -> Self {
		Self {
			idle: VecDeque::new(),
			opening: 0,
		}
	}

	/// Hold room for a decoder about to be created, if `max` leaves any.
	fn reserve(&mut self, max: usize) -> bool {
		let room = self.idle.len() + self.opening < max;
		self.opening += usize::from(room);
		room
	}

	/// Keep `decoder`, returning the one it leaves no room for.
	fn give(&mut self, decoder: T, max: usize) -> Option<T> {
		self.idle.push_back(decoder);
		(self.idle.len() > max).then(|| self.idle.pop_front()).flatten()
	}

	fn take(&mut self, fits: impl Fn(&T) -> bool) -> Option<T> {
		let index = self.idle.iter().position(fits)?;
		self.idle.remove(index)
	}
}

/// Room held by [`Slots::reserve`], released on drop.
struct Reservation<'a>(&'a Pool);

impl Drop for Reservation<'_> {
	fn drop(&mut self) {
		lock(&self.0.0.slots).opening -= 1;
	}
}

impl Pool {
	/// Keep up to `max_idle` idle decoders, each for coded pictures up to `max_size`, by width and
	/// height alike: 1920x1088 holds a 1080p stream, but not a portrait one. Past `max_idle`, the
	/// decoder idle longest is destroyed.
	#[must_use]
	pub fn new(max_idle: NonZeroUsize, max_size: Size) -> Self {
		Self(Arc::new(Inner {
			max_idle,
			max_size,
			slots: Mutex::new(Slots::new()),
		}))
	}

	/// The largest coded picture a pooled decoder holds.
	#[must_use]
	pub fn max_size(&self) -> Size {
		self.0.max_size
	}

	/// How many decoders are idle now.
	#[must_use]
	pub fn idle(&self) -> usize {
		lock(&self.0.slots).idle.len()
	}

	/// Create an idle decoder for a progressive stream opened with `cuda` and `config`, returning
	/// whether it did: not when the pool is full, or for a codec it does not keep. Blocks while the
	/// driver works.
	///
	/// # Errors
	///
	/// Returns what [`Decoder::open`](super::Decoder::open) would, and [`Error::Unsupported`] when
	/// the GPU cannot decode the pool's largest picture.
	pub fn prewarm(&self, cuda: &Arc<CudaContext>, config: &Config) -> Result<bool, Error> {
		let api = cuvid::Api::get().map_err(cuda::Error::from)?;
		self.prewarm_with(api, &(cuda.clone() as Arc<dyn Device>), config)
	}

	pub(super) fn prewarm_with(
		&self,
		api: &'static cuvid::Api,
		device: &Arc<dyn Device>,
		config: &Config,
	) -> Result<bool, Error> {
		config.check()?;
		let mode = Mode {
			codec: config.codec,
			deinterlace: deinterlace_mode(config.deinterlace, true),
		};
		if !pools(mode.codec) || !lock(&self.0.slots).reserve(self.0.max_idle.get()) {
			return Ok(false);
		}
		let _reservation = Reservation(self);
		device.bind()?;
		let max = self.0.max_size;
		// SAFETY: the context is current.
		unsafe { caps::check(api, &**device, mode.codec, Coded::Exact(max)) }?;
		// The GPU's limits are far below `c_int`'s.
		let geometry = Geometry::new(max, [0, 0, max.width as c_int, max.height as c_int], None)?;
		let queue_depth = config.queue_depth.get();
		self.give(Hardware::new(api, device, mode, geometry, max, SURFACES, queue_depth)?);
		Ok(true)
	}

	/// Take an idle decoder `fits` accepts.
	pub(super) fn take(&self, fits: impl Fn(&Hardware) -> bool) -> Option<Hardware> {
		lock(&self.0.slots).take(fits)
	}

	/// Keep `decoder` for the next stream it fits.
	pub(super) fn give(&self, decoder: Hardware) {
		let evicted = lock(&self.0.slots).give(decoder, self.0.max_idle.get());
		// Only now, with the lock released, since the driver takes its time.
		drop(evicted);
	}
}

impl fmt::Debug for Pool {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Pool")
			.field("max_idle", &self.0.max_idle)
			.field("max_size", &self.0.max_size)
			.field("idle", &self.idle())
			.finish()
	}
}

#[cfg(test)]
mod test;
