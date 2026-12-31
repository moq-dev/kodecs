//! A libasound that lives in memory, so Miri and the fuzzer can run the wrappers without the library.
//!
//! It models one sound card: PCM states, negotiated parameter ranges, transfers and enumeration.
//! Every object it hands out is a separate heap allocation, so Miri and AddressSanitizer see a bad
//! access, and it also panics when the wrappers pass an object that is null, freed, of another type,
//! or not yet configured. Any fallible call can be made to fail with [`fail`] or [`fail_nth`].
//!
//! Each thread has a driver of its own, so tests do not see each other's objects.

use crate::{
	alsa::{self, Symbols},
	pcm::timestamp::Buffer,
};
use libc::{EAGAIN, EBADFD, EINVAL, ENODEV, ENOENT, ENXIO, EPIPE, ESTRPIPE, c_char, c_int, c_uint, c_ushort, c_void};
use std::{cell::RefCell, collections::BTreeMap, ffi::CStr, ptr};

type SFrames = alsa::snd_pcm_sframes_t;
type UFrames = alsa::snd_pcm_uframes_t;

/// What an armed call does instead of its usual work.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fault {
	/// Fail with this positive errno.
	Errno(c_int),
	/// Report success, but leave the pointer it should write or return null.
	Null,
	/// Report this value where the call returns or stores one, or cap a transfer to it.
	/// Strings turn into invalid UTF-8.
	Value(c_int),
}

#[derive(Default)]
struct Driver {
	/// Objects handed out and not freed, by address, with their type.
	live: BTreeMap<usize, &'static str>,
	named: BTreeMap<&'static str, Fault>,
	nth: Option<(usize, Fault)>,
	written: Written,
}

/// The bytes of playback frames the driver accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Written {
	pub(crate) len: usize,
	hash: u32,
}

impl Written {
	pub(crate) fn push(&mut self, bytes: &[u8]) {
		self.len += bytes.len();
		self.hash = bytes.iter().fold(self.hash, |hash, &byte| {
			hash.wrapping_mul(31).wrapping_add(u32::from(byte) + 1)
		});
	}
}

thread_local! {
	static DRIVER: RefCell<Driver> = RefCell::default();
}

/// Point the crate at this driver, forgetting what an earlier run on this thread left in it.
pub(crate) fn install() {
	crate::loader::select_mock();
	DRIVER.take();
}

/// Arm the next call of `name`.
#[cfg(test)]
pub(crate) fn fail(name: &'static str, fault: Fault) {
	DRIVER.with_borrow_mut(|driver| driver.named.insert(name, fault));
}

/// Arm the `nth` fallible call from now, counting from zero. It replaces an earlier one.
pub(crate) fn fail_nth(nth: usize, fault: Fault) {
	DRIVER.with_borrow_mut(|driver| driver.nth = Some((nth, fault)));
}

/// Whether the fault armed by [`fail_nth`] is still waiting for its call.
#[cfg(test)]
pub(crate) fn pending() -> bool {
	DRIVER.with_borrow(|driver| driver.nth.is_some())
}

/// Take the record of playback bytes accepted since the last call.
pub(crate) fn take_written() -> Written {
	DRIVER.with_borrow_mut(|driver| std::mem::take(&mut driver.written))
}

/// The `index`th byte any capture stream records.
pub(crate) fn recorded(index: usize) -> u8 {
	(index % 251) as u8
}

/// Fail unless the wrappers freed everything and every named fault fired.
pub(crate) fn assert_released() {
	DRIVER.with_borrow(|driver| {
		assert!(driver.live.is_empty(), "objects left: {:?}", driver.live.values());
		assert!(driver.named.is_empty(), "calls never made: {:?}", driver.named.keys());
	});
}

/// Enter a fallible call: `Err` is the errno to fail with, and `Some` a fault for the call to apply.
fn call(name: &'static str) -> Result<Option<Fault>, c_int> {
	let fault = DRIVER.with_borrow_mut(|driver| {
		let nth = match driver.nth.take() {
			Some((0, fault)) => Some(fault),
			later => {
				driver.nth = later.map(|(nth, fault)| (nth - 1, fault));
				None
			}
		};
		driver.named.remove(name).or(nth)
	});
	match fault {
		Some(Fault::Errno(errno)) => Err(errno),
		fault => Ok(fault),
	}
}

/// The value to report from a call that cannot fail, unless a fault replaces it.
fn value(name: &'static str) -> Option<c_int> {
	match call(name) {
		Ok(Some(Fault::Value(value))) => Some(value),
		_ => None,
	}
}

fn code(result: Result<c_int, c_int>) -> c_int {
	result.unwrap_or_else(|errno| -errno)
}

fn frames(result: Result<SFrames, c_int>) -> SFrames {
	result.unwrap_or_else(|errno| -SFrames::from(errno))
}

/// Widen or narrow between the C types, whose widths depend on the target.
fn convert<T, U: TryFrom<T>>(value: T) -> U {
	U::try_from(value)
		.ok()
		.expect("the driver's values fit every C type it reports them in")
}

/// An opaque C type and what the driver keeps behind it.
trait Handle {
	const NAME: &'static str;
	type Object;
}

macro_rules! handles {
	($($c:ty => $object:ty),* $(,)?) => {
		$(impl Handle for $c {
			const NAME: &'static str = stringify!($object);
			type Object = $object;
		})*
	};
}

handles! {
	alsa::snd_pcm_t => Pcm,
	alsa::snd_pcm_hw_params_t => Hw,
	alsa::snd_pcm_sw_params_t => Sw,
	alsa::snd_pcm_status_t => Status,
	alsa::snd_pcm_info_t => Info,
	alsa::snd_ctl_t => Ctl,
}

/// Hand out `object` through `out`, as the libasound call `name`.
///
/// # Safety
///
/// `out` must be valid for a write.
unsafe fn create<C: Handle>(name: &'static str, out: *mut *mut C, object: C::Object) -> c_int {
	code(call(name).map(|fault| {
		let object = match fault {
			Some(Fault::Null) => ptr::null_mut(),
			_ => {
				let object = Box::into_raw(Box::new(object));
				DRIVER.with_borrow_mut(|driver| driver.live.insert(object.addr(), C::NAME));
				object.cast()
			}
		};
		unsafe { out.write(object) };
		0
	}))
}

/// Borrow a live object, panicking on any other pointer.
///
/// # Safety
///
/// The caller must not hold another borrow of the object.
unsafe fn get<'a, C: Handle>(p: *const C) -> &'a mut C::Object {
	let kind = DRIVER.with_borrow(|driver| driver.live.get(&p.addr()).copied());
	assert_eq!(kind, Some(C::NAME), "{p:?} is not a live object of the right type");
	unsafe { &mut *p.cast_mut().cast() }
}

/// Free a live object, panicking on any other pointer.
///
/// # Safety
///
/// Nothing may borrow the object.
unsafe fn free<C: Handle>(p: *mut C) {
	let kind = DRIVER.with_borrow_mut(|driver| driver.live.remove(&p.addr()));
	assert_eq!(
		kind,
		Some(C::NAME),
		"freed {p:?}, which is not a live object of its type"
	);
	drop(unsafe { Box::from_raw(p.cast::<C::Object>()) });
}

/// The values a hardware parameter can still take.
#[derive(Clone, Copy)]
struct Range(u64, u64);

impl Range {
	fn single(self) -> Result<u64, c_int> {
		if self.0 == self.1 { Ok(self.0) } else { Err(EINVAL) }
	}

	fn test(self, value: u64) -> Result<(), c_int> {
		if (self.0..=self.1).contains(&value) {
			Ok(())
		} else {
			Err(EINVAL)
		}
	}

	fn set(&mut self, value: u64) -> Result<(), c_int> {
		self.test(value)?;
		*self = Self(value, value);
		Ok(())
	}

	fn near(&mut self, value: u64) -> u64 {
		let value = value.clamp(self.0, self.1);
		*self = Self(value, value);
		value
	}
}

/// Hardware parameters: malloc gives an empty space, which only `snd_pcm_hw_params_any` fills.
#[derive(Clone, Copy)]
struct Hw {
	filled: bool,
	access: Option<alsa::snd_pcm_access_t>,
	format: Option<alsa::snd_pcm_format_t>,
	resample: c_uint,
	channels: Range,
	rate: Range,
	period: Range,
	buffer: Range,
}

const EMPTY: Hw = Hw {
	filled: false,
	access: None,
	format: None,
	resample: 1,
	channels: Range(1, 8),
	rate: Range(8_000, 192_000),
	period: Range(16, 4_096),
	buffer: Range(32, 16_384),
};

/// Bytes per sample of the formats the card takes.
fn width(format: alsa::snd_pcm_format_t) -> Result<usize, c_int> {
	// The real library indexes a mask with it.
	assert_ne!(format, alsa::SND_PCM_FORMAT_UNKNOWN, "asked about the unknown format");
	match format {
		alsa::SND_PCM_FORMAT_S8 | alsa::SND_PCM_FORMAT_U8 => Ok(1),
		alsa::SND_PCM_FORMAT_S16_LE..=alsa::SND_PCM_FORMAT_U16_BE => Ok(2),
		alsa::SND_PCM_FORMAT_S24_LE..=alsa::SND_PCM_FORMAT_FLOAT_BE => Ok(4),
		alsa::SND_PCM_FORMAT_FLOAT64_LE | alsa::SND_PCM_FORMAT_FLOAT64_BE => Ok(8),
		_ => Err(EINVAL),
	}
}

/// Borrow parameters that hold a configuration space.
///
/// # Safety
///
/// As for [`get`].
unsafe fn space<'a>(params: *const alsa::snd_pcm_hw_params_t) -> &'a mut Hw {
	let hw = unsafe { get(params) };
	assert!(hw.filled, "used hardware parameters before filling them");
	hw
}

/// Read a hardware parameter into `out`, clearing `dir` unless it is null.
///
/// # Safety
///
/// As for [`get`], with `out` valid for a write and `dir` null or valid for one.
unsafe fn read<T: TryFrom<u64>>(
	name: &'static str,
	params: *const alsa::snd_pcm_hw_params_t,
	out: *mut T,
	dir: *mut c_int,
	value: impl FnOnce(&Hw) -> Result<u64, c_int>,
) -> c_int {
	code((|| {
		call(name)?;
		unsafe {
			out.write(convert(value(space(params))?));
			if !dir.is_null() {
				dir.write(0);
			}
		}
		Ok(0)
	})())
}

/// Change a hardware parameter of an uninstalled configuration.
///
/// # Safety
///
/// As for [`get`], for both objects.
unsafe fn narrow(
	name: &'static str,
	pcm: *mut alsa::snd_pcm_t,
	params: *mut alsa::snd_pcm_hw_params_t,
	change: impl FnOnce(&mut Hw) -> Result<(), c_int>,
) -> c_int {
	code((|| {
		let hw = unsafe {
			get(pcm);
			space(params)
		};
		call(name)?;
		change(hw).map(|()| 0)
	})())
}

/// Move a hardware parameter to the value nearest `*value`, and store what it became.
///
/// # Safety
///
/// As for [`narrow`], with `value` valid for reads and writes, and `dir` null or valid for them.
unsafe fn near<T: TryFrom<u64> + TryInto<u64> + Copy>(
	name: &'static str,
	pcm: *mut alsa::snd_pcm_t,
	params: *mut alsa::snd_pcm_hw_params_t,
	value: *mut T,
	dir: *mut c_int,
	change: impl FnOnce(&mut Hw, u64) -> Result<u64, c_int>,
) -> c_int {
	unsafe {
		narrow(name, pcm, params, |hw| {
			if !dir.is_null() {
				assert!((-1..=1).contains(&dir.read()));
				dir.write(0);
			}
			let wanted = value.read().try_into().ok().expect("unsigned");
			value.write(convert(change(hw, wanted)?));
			Ok(())
		})
	}
}

/// Software parameters: malloc gives an empty set, which only `snd_pcm_sw_params_current` fills.
#[derive(Clone, Copy, Default)]
struct Sw {
	filled: bool,
	avail_min: UFrames,
	start_threshold: UFrames,
	stop_threshold: UFrames,
	boundary: UFrames,
	tstamp_mode: alsa::snd_pcm_tstamp_t,
	tstamp_type: alsa::snd_pcm_tstamp_type_t,
}

/// Run `f` on filled software parameters.
///
/// # Safety
///
/// As for [`get`].
unsafe fn software(name: &'static str, params: *const alsa::snd_pcm_sw_params_t, f: impl FnOnce(&mut Sw)) -> c_int {
	code(call(name).map(|_| {
		let sw = unsafe { get(params) };
		assert!(sw.filled, "used software parameters before filling them");
		f(sw);
		0
	}))
}

struct Pcm {
	stream: alsa::snd_pcm_stream_t,
	nonblock: bool,
	state: alsa::snd_pcm_state_t,
	installed: Option<Hw>,
	sw: Sw,
	/// Playback frames written and not yet played.
	queued: u64,
	/// Capture bytes read so far.
	recorded: usize,
}

impl Pcm {
	fn capture(&self) -> bool {
		self.stream == alsa::SND_PCM_STREAM_CAPTURE
	}

	/// The installed configuration. The rate plugin divides by zero without one.
	fn hw(&self) -> Hw {
		self.installed.expect("used a PCM before installing its parameters")
	}

	fn frame_bytes(&self) -> usize {
		let hw = self.hw();
		let channels: usize = convert(hw.channels.0);
		channels * width(hw.format.expect("installed")).expect("installed")
	}

	/// Whether the stream can transfer.
	fn ready(&self) -> Result<(), c_int> {
		match self.state {
			alsa::SND_PCM_STATE_PREPARED | alsa::SND_PCM_STATE_RUNNING => Ok(()),
			alsa::SND_PCM_STATE_XRUN => Err(EPIPE),
			alsa::SND_PCM_STATE_SUSPENDED => Err(ESTRPIPE),
			_ => Err(EBADFD),
		}
	}

	/// Frames ready. The card always has one period recorded.
	fn avail(&self) -> u64 {
		let hw = self.hw();
		if self.capture() {
			hw.period.0
		} else {
			hw.buffer.0 - self.queued
		}
	}

	/// Play one period.
	fn advance(&mut self) {
		if self.state == alsa::SND_PCM_STATE_RUNNING {
			self.queued = self.queued.saturating_sub(self.hw().period.0);
		}
	}

	fn prepare(&mut self) {
		self.queued = 0;
		self.state = alsa::SND_PCM_STATE_PREPARED;
	}

	/// How many of `size` frames to transfer now.
	fn accept(&mut self, size: UFrames, fault: Option<Fault>) -> Result<u64, c_int> {
		self.ready()?;
		let size: u64 = convert(size);
		let mut count = size;
		if self.nonblock {
			count = count.min(self.avail());
			if count == 0 && size > 0 {
				return Err(EAGAIN);
			}
		}
		if let Some(Fault::Value(limit)) = fault {
			count = count.min(u64::try_from(limit).unwrap_or(0));
		}
		let buffered = if self.capture() { size } else { self.queued + count };
		if buffered > 0 && buffered >= convert(self.sw.start_threshold) {
			self.state = alsa::SND_PCM_STATE_RUNNING;
		}
		Ok(count)
	}
}

/// Run `f` on an installed PCM. An `EPIPE` or `ESTRPIPE` fault also stops the stream.
///
/// # Safety
///
/// As for [`get`].
unsafe fn stream<T>(
	name: &'static str,
	pcm: *mut alsa::snd_pcm_t,
	f: impl FnOnce(&mut Pcm, Option<Fault>) -> Result<T, c_int>,
) -> Result<T, c_int> {
	let pcm = unsafe { get(pcm) };
	pcm.hw();
	let fault = call(name).inspect_err(|&errno| match errno {
		EPIPE => pcm.state = alsa::SND_PCM_STATE_XRUN,
		ESTRPIPE => pcm.state = alsa::SND_PCM_STATE_SUSPENDED,
		_ => {}
	})?;
	f(pcm, fault)
}

#[derive(Clone, Copy, Default)]
struct Status {
	state: alsa::snd_pcm_state_t,
	delay: SFrames,
	avail: UFrames,
	audio: (c_uint, c_uint),
}

#[derive(Default)]
struct Info {
	card: c_int,
	device: c_uint,
	subdevice: c_uint,
	stream: alsa::snd_pcm_stream_t,
}

struct Ctl;

/// A string an info object owns.
///
/// # Safety
///
/// As for [`get`].
unsafe fn info_text(name: &'static str, info: *const alsa::snd_pcm_info_t, text: &'static CStr) -> *const c_char {
	unsafe { get(info) };
	match call(name) {
		Ok(None) => text.as_ptr(),
		Ok(Some(Fault::Value(_))) => c"\xff".as_ptr(),
		_ => ptr::null(),
	}
}

/// A string for the caller to free.
fn allocate(text: &CStr, fault: Option<Fault>) -> *mut c_char {
	let text = match fault {
		None | Some(Fault::Errno(_)) => text,
		Some(Fault::Value(_)) => c"\xff",
		Some(Fault::Null) => return ptr::null_mut(),
	};
	let bytes = text.to_bytes_with_nul();
	// SAFETY: the new allocation is as long as the copy.
	unsafe {
		let out = libc::malloc(bytes.len()).cast::<c_char>();
		assert!(!out.is_null());
		ptr::copy_nonoverlapping(bytes.as_ptr().cast(), out, bytes.len());
		out
	}
}

/// The PCMs the configuration names, each with its `NAME`, `DESC` and `IOID`.
const HINTS: [[Option<&CStr>; 3]; 3] = [
	[Some(c"default"), Some(c"Default\nBoth directions"), None],
	[Some(c"hw:0,0"), Some(c"Speaker"), Some(c"Output")],
	[Some(c"hw:0,2"), None, Some(c"Input")],
];
const HINT_KIND: &str = "hints";
type HintList = [*mut c_void; HINTS.len() + 1];

/// The descriptors every PCM has. `poll` skips a negative one.
const DESCRIPTORS: c_int = 2;

/// Define the driver's functions and the table of them.
macro_rules! symbols {
	($(fn $name:ident($($arg:ident: $type:ty),* $(,)?) $(-> $return:ty)? $body:block)*) => {
		$(unsafe extern "C" fn $name($($arg: $type),*) $(-> $return)? { unsafe { $body } })*

		/// The table of this driver's functions, for a static: dropping it would close no library.
		pub(crate) fn symbols() -> Symbols {
			Symbols {
				// SAFETY: only dropping the table or loading from it uses the handle, and the loader's
				// static keeps the table for the life of the process.
				__library: unsafe { libloading::os::unix::Library::from_raw(ptr::null_mut()) }.into(),
				$($name,)*
			}
		}
	};
}

symbols! {
	fn snd_pcm_open(
		pcm: *mut *mut alsa::snd_pcm_t,
		name: *const c_char,
		stream: alsa::snd_pcm_stream_t,
		mode: c_int,
	) -> c_int {
		if CStr::from_ptr(name) != c"mock" {
			return -ENOENT;
		}
		create("snd_pcm_open", pcm, Pcm {
			stream,
			nonblock: mode & alsa::SND_PCM_NONBLOCK as c_int != 0,
			state: alsa::SND_PCM_STATE_OPEN,
			installed: None,
			sw: Sw::default(),
			queued: 0,
			recorded: 0,
		})
	}
	fn snd_pcm_close(pcm: *mut alsa::snd_pcm_t) -> c_int {
		free(pcm);
		0
	}
	fn snd_pcm_poll_descriptors_count(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_poll_descriptors_count", pcm, |_, fault| Ok(match fault {
			Some(Fault::Value(count)) => count,
			_ => DESCRIPTORS,
		})))
	}
	fn snd_pcm_poll_descriptors(pcm: *mut alsa::snd_pcm_t, pfds: *mut libc::pollfd, space: c_uint) -> c_int {
		code(stream("snd_pcm_poll_descriptors", pcm, |pcm, fault| {
			let events = if pcm.capture() { libc::POLLIN } else { libc::POLLOUT };
			let filled = DESCRIPTORS.min(convert(space));
			for index in 0..convert(filled) {
				pfds.add(index).write(libc::pollfd { fd: -1, events, revents: 0 });
			}
			Ok(match fault {
				Some(Fault::Value(filled)) => filled,
				_ => filled,
			})
		}))
	}
	fn snd_pcm_poll_descriptors_revents(
		pcm: *mut alsa::snd_pcm_t,
		pfds: *mut libc::pollfd,
		nfds: c_uint,
		revents: *mut c_ushort,
	) -> c_int {
		code(stream("snd_pcm_poll_descriptors_revents", pcm, |_, _| {
			// PipeWire's plugin asserts its count too.
			assert_eq!(nfds, convert::<_, c_uint>(DESCRIPTORS));
			let fds = std::slice::from_raw_parts(pfds, convert(nfds));
			revents.write(fds.iter().fold(0, |all, fd| all | fd.revents as c_ushort));
			Ok(0)
		}))
	}
	fn snd_pcm_info(pcm: *mut alsa::snd_pcm_t, info: *mut alsa::snd_pcm_info_t) -> c_int {
		code(stream("snd_pcm_info", pcm, |pcm, _| {
			*get(info) = Info { stream: pcm.stream, ..Info::default() };
			Ok(0)
		}))
	}
	fn snd_pcm_hw_params_current(pcm: *mut alsa::snd_pcm_t, params: *mut alsa::snd_pcm_hw_params_t) -> c_int {
		code(stream("snd_pcm_hw_params_current", pcm, |pcm, _| {
			*get(params) = pcm.hw();
			Ok(0)
		}))
	}
	fn snd_pcm_hw_params(pcm: *mut alsa::snd_pcm_t, params: *mut alsa::snd_pcm_hw_params_t) -> c_int {
		narrow("snd_pcm_hw_params", pcm, params, |hw| {
			hw.access.ok_or(EINVAL)?;
			hw.format.ok_or(EINVAL)?;
			hw.channels.near(0);
			hw.rate.near(48_000);
			hw.period.near(0);
			hw.buffer.near(u64::MAX);
			if hw.buffer.0 < hw.period.0 {
				return Err(EINVAL);
			}
			let pcm = get(pcm);
			pcm.installed = Some(*hw);
			let buffer = convert(hw.buffer.0);
			pcm.sw = Sw {
				filled: true,
				avail_min: convert(hw.period.0),
				start_threshold: 1,
				stop_threshold: buffer,
				boundary: buffer << 8,
				..Sw::default()
			};
			pcm.prepare();
			Ok(())
		})
	}
	fn snd_pcm_sw_params_current(pcm: *mut alsa::snd_pcm_t, params: *mut alsa::snd_pcm_sw_params_t) -> c_int {
		code(stream("snd_pcm_sw_params_current", pcm, |pcm, _| {
			*get(params) = pcm.sw;
			Ok(0)
		}))
	}
	fn snd_pcm_sw_params(pcm: *mut alsa::snd_pcm_t, params: *mut alsa::snd_pcm_sw_params_t) -> c_int {
		code(stream("snd_pcm_sw_params", pcm, |pcm, _| {
			let sw = *get(params);
			assert!(sw.filled, "installed software parameters before filling them");
			if sw.avail_min == 0 {
				return Err(EINVAL);
			}
			pcm.sw = sw;
			Ok(0)
		}))
	}
	fn snd_pcm_prepare(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_prepare", pcm, |pcm, _| {
			pcm.prepare();
			Ok(0)
		}))
	}
	fn snd_pcm_reset(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_reset", pcm, |pcm, _| {
			pcm.ready()?;
			pcm.queued = 0;
			Ok(0)
		}))
	}
	fn snd_pcm_status(pcm: *mut alsa::snd_pcm_t, status: *mut alsa::snd_pcm_status_t) -> c_int {
		code(stream("snd_pcm_status", pcm, |pcm, _| {
			let status = get(status);
			*status = Status {
				state: pcm.state,
				delay: convert(pcm.queued),
				avail: convert(pcm.avail()),
				audio: status.audio,
			};
			Ok(0)
		}))
	}
	fn snd_pcm_start(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_start", pcm, |pcm, _| {
			if pcm.state != alsa::SND_PCM_STATE_PREPARED {
				return Err(EBADFD);
			}
			pcm.state = alsa::SND_PCM_STATE_RUNNING;
			Ok(0)
		}))
	}
	fn snd_pcm_drop(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_drop", pcm, |pcm, _| {
			pcm.queued = 0;
			pcm.state = alsa::SND_PCM_STATE_SETUP;
			Ok(0)
		}))
	}
	fn snd_pcm_drain(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_drain", pcm, |pcm, _| {
			pcm.ready()?;
			pcm.queued = 0;
			pcm.state = alsa::SND_PCM_STATE_SETUP;
			Ok(0)
		}))
	}
	fn snd_pcm_pause(pcm: *mut alsa::snd_pcm_t, enable: c_int) -> c_int {
		code(stream("snd_pcm_pause", pcm, |pcm, _| {
			let (from, to) = match enable {
				0 => (alsa::SND_PCM_STATE_PAUSED, alsa::SND_PCM_STATE_RUNNING),
				_ => (alsa::SND_PCM_STATE_RUNNING, alsa::SND_PCM_STATE_PAUSED),
			};
			if pcm.state != from {
				return Err(EBADFD);
			}
			pcm.state = to;
			Ok(0)
		}))
	}
	fn snd_pcm_state(pcm: *mut alsa::snd_pcm_t) -> alsa::snd_pcm_state_t {
		let state = get(pcm).state;
		value("snd_pcm_state").map_or(state, |value| value as alsa::snd_pcm_state_t)
	}
	fn snd_pcm_delay(pcm: *mut alsa::snd_pcm_t, delayp: *mut SFrames) -> c_int {
		code(stream("snd_pcm_delay", pcm, |pcm, _| {
			pcm.ready()?;
			delayp.write(convert(pcm.queued));
			Ok(0)
		}))
	}
	fn snd_pcm_resume(pcm: *mut alsa::snd_pcm_t) -> c_int {
		code(stream("snd_pcm_resume", pcm, |pcm, _| {
			if pcm.state != alsa::SND_PCM_STATE_SUSPENDED {
				return Err(EBADFD);
			}
			pcm.state = alsa::SND_PCM_STATE_RUNNING;
			Ok(0)
		}))
	}
	fn snd_pcm_avail(pcm: *mut alsa::snd_pcm_t) -> SFrames {
		frames(stream("snd_pcm_avail", pcm, |pcm, _| {
			pcm.ready()?;
			pcm.advance();
			Ok(convert(pcm.avail()))
		}))
	}
	fn snd_pcm_avail_update(pcm: *mut alsa::snd_pcm_t) -> SFrames {
		frames(stream("snd_pcm_avail_update", pcm, |pcm, _| {
			pcm.ready()?;
			Ok(convert(pcm.avail()))
		}))
	}
	fn snd_pcm_avail_delay(pcm: *mut alsa::snd_pcm_t, availp: *mut SFrames, delayp: *mut SFrames) -> c_int {
		code(stream("snd_pcm_avail_delay", pcm, |pcm, _| {
			pcm.ready()?;
			pcm.advance();
			availp.write(convert(pcm.avail()));
			delayp.write(convert(pcm.queued));
			Ok(0)
		}))
	}
	fn snd_pcm_writei(pcm: *mut alsa::snd_pcm_t, buffer: *const c_void, size: UFrames) -> SFrames {
		frames(stream("snd_pcm_writei", pcm, |pcm, fault| {
			assert!(!pcm.capture(), "wrote to a capture stream");
			let frame = pcm.frame_bytes();
			let requested: usize = convert(size);
			// Read every frame offered, so a short slice shows even when the driver takes less.
			let bytes = std::slice::from_raw_parts(buffer.cast::<u8>(), requested * frame).to_vec();
			let count = pcm.accept(size, fault)?;
			let accepted: usize = convert(count);
			DRIVER.with_borrow_mut(|driver| driver.written.push(&bytes[..accepted * frame]));
			// A blocking write returns once the last frames fit.
			pcm.queued = (pcm.queued + count).min(pcm.hw().buffer.0);
			Ok(convert(count))
		}))
	}
	fn snd_pcm_readi(pcm: *mut alsa::snd_pcm_t, buffer: *mut c_void, size: UFrames) -> SFrames {
		frames(stream("snd_pcm_readi", pcm, |pcm, fault| {
			assert!(pcm.capture(), "read from a playback stream");
			let count = pcm.accept(size, fault)?;
			let frames: usize = convert(count);
			let bytes = std::slice::from_raw_parts_mut(buffer.cast::<u8>(), frames * pcm.frame_bytes());
			for byte in bytes {
				*byte = recorded(pcm.recorded);
				pcm.recorded += 1;
			}
			Ok(convert(count))
		}))
	}
	fn snd_pcm_wait(pcm: *mut alsa::snd_pcm_t, timeout: c_int) -> c_int {
		code(stream("snd_pcm_wait", pcm, |pcm, _| {
			assert!(timeout >= -1);
			pcm.ready()?;
			if timeout != 0 {
				pcm.advance();
			}
			Ok(c_int::from(pcm.avail() >= convert(pcm.sw.avail_min)))
		}))
	}
	fn snd_pcm_recover(pcm: *mut alsa::snd_pcm_t, err: c_int, _silent: c_int) -> c_int {
		assert!(err < 0, "recovered from {err}, which is no error");
		code(stream("snd_pcm_recover", pcm, |pcm, _| match -err {
			libc::EINTR => Ok(0),
			EPIPE | ESTRPIPE => {
				pcm.prepare();
				Ok(0)
			}
			errno => Err(errno),
		}))
	}
	fn snd_pcm_get_params(pcm: *mut alsa::snd_pcm_t, buffer_size: *mut UFrames, period_size: *mut UFrames) -> c_int {
		code(stream("snd_pcm_get_params", pcm, |pcm, _| {
			buffer_size.write(convert(pcm.hw().buffer.0));
			period_size.write(convert(pcm.hw().period.0));
			Ok(0)
		}))
	}

	fn snd_pcm_info_malloc(ptr: *mut *mut alsa::snd_pcm_info_t) -> c_int {
		create("snd_pcm_info_malloc", ptr, Info::default())
	}
	fn snd_pcm_info_free(obj: *mut alsa::snd_pcm_info_t) {
		free(obj);
	}
	fn snd_pcm_info_get_device(obj: *const alsa::snd_pcm_info_t) -> c_uint {
		get(obj).device
	}
	fn snd_pcm_info_get_subdevice(obj: *const alsa::snd_pcm_info_t) -> c_uint {
		get(obj).subdevice
	}
	fn snd_pcm_info_get_stream(obj: *const alsa::snd_pcm_info_t) -> alsa::snd_pcm_stream_t {
		let stream = get(obj).stream;
		value("snd_pcm_info_get_stream").map_or(stream, |value| value as alsa::snd_pcm_stream_t)
	}
	fn snd_pcm_info_get_card(obj: *const alsa::snd_pcm_info_t) -> c_int {
		get(obj).card
	}
	fn snd_pcm_info_get_id(obj: *const alsa::snd_pcm_info_t) -> *const c_char {
		info_text("snd_pcm_info_get_id", obj, c"Mock Analog")
	}
	fn snd_pcm_info_get_name(obj: *const alsa::snd_pcm_info_t) -> *const c_char {
		info_text("snd_pcm_info_get_name", obj, c"Mock PCM")
	}
	fn snd_pcm_info_get_subdevice_name(obj: *const alsa::snd_pcm_info_t) -> *const c_char {
		info_text("snd_pcm_info_get_subdevice_name", obj, c"subdevice #0")
	}
	fn snd_pcm_info_get_subdevices_count(obj: *const alsa::snd_pcm_info_t) -> c_uint {
		get(obj);
		1
	}
	fn snd_pcm_info_get_subdevices_avail(obj: *const alsa::snd_pcm_info_t) -> c_uint {
		get(obj);
		1
	}
	fn snd_pcm_info_set_device(obj: *mut alsa::snd_pcm_info_t, val: c_uint) {
		get(obj).device = val;
	}
	fn snd_pcm_info_set_subdevice(obj: *mut alsa::snd_pcm_info_t, val: c_uint) {
		get(obj).subdevice = val;
	}
	fn snd_pcm_info_set_stream(obj: *mut alsa::snd_pcm_info_t, val: alsa::snd_pcm_stream_t) {
		get(obj).stream = val;
	}

	fn snd_pcm_hw_params_malloc(ptr: *mut *mut alsa::snd_pcm_hw_params_t) -> c_int {
		create("snd_pcm_hw_params_malloc", ptr, EMPTY)
	}
	fn snd_pcm_hw_params_free(obj: *mut alsa::snd_pcm_hw_params_t) {
		free(obj);
	}
	fn snd_pcm_hw_params_any(pcm: *mut alsa::snd_pcm_t, params: *mut alsa::snd_pcm_hw_params_t) -> c_int {
		code(call("snd_pcm_hw_params_any").map(|_| {
			get(pcm);
			*get(params) = Hw { filled: true, ..EMPTY };
			0
		}))
	}
	fn snd_pcm_hw_params_can_pause(params: *const alsa::snd_pcm_hw_params_t) -> c_int {
		space(params);
		1
	}
	fn snd_pcm_hw_params_can_resume(params: *const alsa::snd_pcm_hw_params_t) -> c_int {
		space(params);
		0
	}
	fn snd_pcm_hw_params_supports_audio_ts_type(params: *const alsa::snd_pcm_hw_params_t, type_: c_int) -> c_int {
		space(params);
		c_int::from(type_ == alsa::SND_PCM_AUDIO_TSTAMP_TYPE_LINK as c_int)
	}
	fn snd_pcm_hw_params_get_access(params: *const alsa::snd_pcm_hw_params_t, access: *mut alsa::snd_pcm_access_t) -> c_int {
		code(call("snd_pcm_hw_params_get_access").and_then(|fault| {
			access.write(match fault {
				Some(Fault::Value(value)) => value as alsa::snd_pcm_access_t,
				_ => space(params).access.ok_or(EINVAL)?,
			});
			Ok(0)
		}))
	}
	fn snd_pcm_hw_params_test_access(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		access: alsa::snd_pcm_access_t,
	) -> c_int {
		narrow("snd_pcm_hw_params_test_access", pcm, params, |_| match access {
			alsa::SND_PCM_ACCESS_RW_INTERLEAVED => Ok(()),
			_ => Err(EINVAL),
		})
	}
	fn snd_pcm_hw_params_set_access(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		access: alsa::snd_pcm_access_t,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_access", pcm, params, |hw| match access {
			alsa::SND_PCM_ACCESS_RW_INTERLEAVED => {
				hw.access = Some(access);
				Ok(())
			}
			_ => Err(EINVAL),
		})
	}
	fn snd_pcm_hw_params_get_format(params: *const alsa::snd_pcm_hw_params_t, val: *mut alsa::snd_pcm_format_t) -> c_int {
		code(call("snd_pcm_hw_params_get_format").and_then(|fault| {
			val.write(match fault {
				Some(Fault::Value(value)) => value,
				_ => space(params).format.ok_or(EINVAL)?,
			});
			Ok(0)
		}))
	}
	fn snd_pcm_hw_params_test_format(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: alsa::snd_pcm_format_t,
	) -> c_int {
		narrow("snd_pcm_hw_params_test_format", pcm, params, |_| width(val).map(drop))
	}
	fn snd_pcm_hw_params_set_format(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: alsa::snd_pcm_format_t,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_format", pcm, params, |hw| {
			width(val)?;
			hw.format = Some(val);
			Ok(())
		})
	}
	fn snd_pcm_hw_params_get_channels(params: *const alsa::snd_pcm_hw_params_t, val: *mut c_uint) -> c_int {
		code(call("snd_pcm_hw_params_get_channels").and_then(|fault| {
			val.write(match fault {
				// Any other wrong count would misstate the layout of memory, which the wrappers must trust.
				Some(Fault::Value(0)) => 0,
				_ => convert(space(params).channels.single()?),
			});
			Ok(0)
		}))
	}
	fn snd_pcm_hw_params_get_channels_min(params: *const alsa::snd_pcm_hw_params_t, val: *mut c_uint) -> c_int {
		read("snd_pcm_hw_params_get_channels_min", params, val, ptr::null_mut(), |hw| Ok(hw.channels.0))
	}
	fn snd_pcm_hw_params_get_channels_max(params: *const alsa::snd_pcm_hw_params_t, val: *mut c_uint) -> c_int {
		read("snd_pcm_hw_params_get_channels_max", params, val, ptr::null_mut(), |hw| Ok(hw.channels.1))
	}
	fn snd_pcm_hw_params_test_channels(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: c_uint,
	) -> c_int {
		narrow("snd_pcm_hw_params_test_channels", pcm, params, |hw| hw.channels.test(val.into()))
	}
	fn snd_pcm_hw_params_set_channels(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: c_uint,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_channels", pcm, params, |hw| hw.channels.set(val.into()))
	}
	fn snd_pcm_hw_params_set_channels_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
	) -> c_int {
		near("snd_pcm_hw_params_set_channels_near", pcm, params, val, ptr::null_mut(), |hw, v| Ok(hw.channels.near(v)))
	}
	fn snd_pcm_hw_params_get_rate(params: *const alsa::snd_pcm_hw_params_t, val: *mut c_uint, dir: *mut c_int) -> c_int {
		read("snd_pcm_hw_params_get_rate", params, val, dir, |hw| hw.rate.single())
	}
	fn snd_pcm_hw_params_get_rate_min(params: *const alsa::snd_pcm_hw_params_t, val: *mut c_uint, dir: *mut c_int) -> c_int {
		read("snd_pcm_hw_params_get_rate_min", params, val, dir, |hw| Ok(hw.rate.0))
	}
	fn snd_pcm_hw_params_get_rate_max(params: *const alsa::snd_pcm_hw_params_t, val: *mut c_uint, dir: *mut c_int) -> c_int {
		read("snd_pcm_hw_params_get_rate_max", params, val, dir, |hw| Ok(hw.rate.1))
	}
	fn snd_pcm_hw_params_test_rate(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: c_uint,
		_dir: c_int,
	) -> c_int {
		narrow("snd_pcm_hw_params_test_rate", pcm, params, |hw| hw.rate.test(val.into()))
	}
	fn snd_pcm_hw_params_set_rate(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: c_uint,
		_dir: c_int,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_rate", pcm, params, |hw| hw.rate.set(val.into()))
	}
	fn snd_pcm_hw_params_set_rate_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
		dir: *mut c_int,
	) -> c_int {
		near("snd_pcm_hw_params_set_rate_near", pcm, params, val, dir, |hw, v| Ok(hw.rate.near(v)))
	}
	fn snd_pcm_hw_params_set_rate_resample(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: c_uint,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_rate_resample", pcm, params, |hw| {
			hw.resample = val;
			Ok(())
		})
	}
	fn snd_pcm_hw_params_get_rate_resample(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
	) -> c_int {
		narrow("snd_pcm_hw_params_get_rate_resample", pcm, params, |hw| {
			val.write(hw.resample);
			Ok(())
		})
	}
	fn snd_pcm_hw_params_get_period_time(
		params: *const alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
		dir: *mut c_int,
	) -> c_int {
		read("snd_pcm_hw_params_get_period_time", params, val, dir, |hw| {
			Ok(hw.period.single()? * 1_000_000 / hw.rate.single()?)
		})
	}
	fn snd_pcm_hw_params_set_period_time_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
		dir: *mut c_int,
	) -> c_int {
		near("snd_pcm_hw_params_set_period_time_near", pcm, params, val, dir, |hw, v| {
			let rate = hw.rate.single()?;
			Ok(hw.period.near(v * rate / 1_000_000) * 1_000_000 / rate)
		})
	}
	fn snd_pcm_hw_params_get_period_size(
		params: *const alsa::snd_pcm_hw_params_t,
		frames: *mut UFrames,
		dir: *mut c_int,
	) -> c_int {
		read("snd_pcm_hw_params_get_period_size", params, frames, dir, |hw| hw.period.single())
	}
	fn snd_pcm_hw_params_get_period_size_min(
		params: *const alsa::snd_pcm_hw_params_t,
		frames: *mut UFrames,
		dir: *mut c_int,
	) -> c_int {
		read("snd_pcm_hw_params_get_period_size_min", params, frames, dir, |hw| Ok(hw.period.0))
	}
	fn snd_pcm_hw_params_get_period_size_max(
		params: *const alsa::snd_pcm_hw_params_t,
		frames: *mut UFrames,
		dir: *mut c_int,
	) -> c_int {
		read("snd_pcm_hw_params_get_period_size_max", params, frames, dir, |hw| Ok(hw.period.1))
	}
	fn snd_pcm_hw_params_set_period_size(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: UFrames,
		_dir: c_int,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_period_size", pcm, params, |hw| hw.period.set(convert(val)))
	}
	fn snd_pcm_hw_params_set_period_size_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut UFrames,
		dir: *mut c_int,
	) -> c_int {
		near("snd_pcm_hw_params_set_period_size_near", pcm, params, val, dir, |hw, v| Ok(hw.period.near(v)))
	}
	fn snd_pcm_hw_params_set_periods(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: c_uint,
		_dir: c_int,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_periods", pcm, params, |hw| {
			let period = hw.period.single()?;
			hw.buffer.set(period * u64::from(val))
		})
	}
	fn snd_pcm_hw_params_set_periods_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
		dir: *mut c_int,
	) -> c_int {
		near("snd_pcm_hw_params_set_periods_near", pcm, params, val, dir, |hw, v| {
			let period = hw.period.single()?;
			Ok(hw.buffer.near(period * v) / period)
		})
	}
	fn snd_pcm_hw_params_set_buffer_time_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut c_uint,
		dir: *mut c_int,
	) -> c_int {
		near("snd_pcm_hw_params_set_buffer_time_near", pcm, params, val, dir, |hw, v| {
			let rate = hw.rate.single()?;
			Ok(hw.buffer.near(v * rate / 1_000_000) * 1_000_000 / rate)
		})
	}
	fn snd_pcm_hw_params_get_buffer_size(params: *const alsa::snd_pcm_hw_params_t, val: *mut UFrames) -> c_int {
		read("snd_pcm_hw_params_get_buffer_size", params, val, ptr::null_mut(), |hw| hw.buffer.single())
	}
	fn snd_pcm_hw_params_get_buffer_size_min(params: *const alsa::snd_pcm_hw_params_t, val: *mut UFrames) -> c_int {
		read("snd_pcm_hw_params_get_buffer_size_min", params, val, ptr::null_mut(), |hw| Ok(hw.buffer.0))
	}
	fn snd_pcm_hw_params_get_buffer_size_max(params: *const alsa::snd_pcm_hw_params_t, val: *mut UFrames) -> c_int {
		read("snd_pcm_hw_params_get_buffer_size_max", params, val, ptr::null_mut(), |hw| Ok(hw.buffer.1))
	}
	fn snd_pcm_hw_params_set_buffer_size(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: UFrames,
	) -> c_int {
		narrow("snd_pcm_hw_params_set_buffer_size", pcm, params, |hw| hw.buffer.set(convert(val)))
	}
	fn snd_pcm_hw_params_set_buffer_size_near(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_hw_params_t,
		val: *mut UFrames,
	) -> c_int {
		near("snd_pcm_hw_params_set_buffer_size_near", pcm, params, val, ptr::null_mut(), |hw, v| Ok(hw.buffer.near(v)))
	}

	fn snd_pcm_sw_params_malloc(ptr: *mut *mut alsa::snd_pcm_sw_params_t) -> c_int {
		create("snd_pcm_sw_params_malloc", ptr, Sw::default())
	}
	fn snd_pcm_sw_params_free(obj: *mut alsa::snd_pcm_sw_params_t) {
		free(obj);
	}
	fn snd_pcm_sw_params_get_boundary(params: *const alsa::snd_pcm_sw_params_t, val: *mut UFrames) -> c_int {
		software("snd_pcm_sw_params_get_boundary", params, |sw| val.write(sw.boundary))
	}
	fn snd_pcm_sw_params_set_tstamp_mode(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_sw_params_t,
		val: alsa::snd_pcm_tstamp_t,
	) -> c_int {
		get(pcm);
		software("snd_pcm_sw_params_set_tstamp_mode", params, |sw| sw.tstamp_mode = val)
	}
	fn snd_pcm_sw_params_get_tstamp_mode(
		params: *const alsa::snd_pcm_sw_params_t,
		val: *mut alsa::snd_pcm_tstamp_t,
	) -> c_int {
		software("snd_pcm_sw_params_get_tstamp_mode", params, |sw| val.write(sw.tstamp_mode))
	}
	fn snd_pcm_sw_params_set_tstamp_type(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_sw_params_t,
		val: alsa::snd_pcm_tstamp_type_t,
	) -> c_int {
		get(pcm);
		software("snd_pcm_sw_params_set_tstamp_type", params, |sw| sw.tstamp_type = val)
	}
	fn snd_pcm_sw_params_get_tstamp_type(
		params: *const alsa::snd_pcm_sw_params_t,
		val: *mut alsa::snd_pcm_tstamp_type_t,
	) -> c_int {
		software("snd_pcm_sw_params_get_tstamp_type", params, |sw| val.write(sw.tstamp_type))
	}
	fn snd_pcm_sw_params_set_avail_min(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_sw_params_t,
		val: UFrames,
	) -> c_int {
		get(pcm);
		software("snd_pcm_sw_params_set_avail_min", params, |sw| sw.avail_min = val)
	}
	fn snd_pcm_sw_params_get_avail_min(params: *const alsa::snd_pcm_sw_params_t, val: *mut UFrames) -> c_int {
		software("snd_pcm_sw_params_get_avail_min", params, |sw| val.write(sw.avail_min))
	}
	fn snd_pcm_sw_params_set_start_threshold(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_sw_params_t,
		val: UFrames,
	) -> c_int {
		get(pcm);
		software("snd_pcm_sw_params_set_start_threshold", params, |sw| sw.start_threshold = val)
	}
	fn snd_pcm_sw_params_get_start_threshold(params: *const alsa::snd_pcm_sw_params_t, val: *mut UFrames) -> c_int {
		software("snd_pcm_sw_params_get_start_threshold", params, |sw| val.write(sw.start_threshold))
	}
	fn snd_pcm_sw_params_set_stop_threshold(
		pcm: *mut alsa::snd_pcm_t,
		params: *mut alsa::snd_pcm_sw_params_t,
		val: UFrames,
	) -> c_int {
		get(pcm);
		software("snd_pcm_sw_params_set_stop_threshold", params, |sw| sw.stop_threshold = val)
	}
	fn snd_pcm_sw_params_get_stop_threshold(params: *const alsa::snd_pcm_sw_params_t, val: *mut UFrames) -> c_int {
		software("snd_pcm_sw_params_get_stop_threshold", params, |sw| val.write(sw.stop_threshold))
	}

	fn snd_pcm_status_malloc(ptr: *mut *mut alsa::snd_pcm_status_t) -> c_int {
		create("snd_pcm_status_malloc", ptr, Status::default())
	}
	fn snd_pcm_status_free(obj: *mut alsa::snd_pcm_status_t) {
		free(obj);
	}
	fn snd_pcm_status_get_state(obj: *const alsa::snd_pcm_status_t) -> alsa::snd_pcm_state_t {
		let state = get(obj).state;
		value("snd_pcm_status_get_state").map_or(state, |value| value as alsa::snd_pcm_state_t)
	}
	fn snd_pcm_status_get_trigger_htstamp(obj: *const alsa::snd_pcm_status_t, ptr: *mut Buffer) {
		get(obj);
		// As a 32-bit library without time64 writes it. A real library uses one layout throughout.
		ptr.cast::<[i32; 2]>().write([-1, 5]);
	}
	fn snd_pcm_status_get_htstamp(obj: *const alsa::snd_pcm_status_t, ptr: *mut Buffer) {
		get(obj);
		ptr.cast::<[i64; 2]>().write([1 << 32, 7]);
	}
	fn snd_pcm_status_get_audio_htstamp(obj: *const alsa::snd_pcm_status_t, ptr: *mut Buffer) {
		let (clock, report_delay) = get(obj).audio;
		ptr.cast::<[i64; 2]>().write([clock.into(), report_delay.into()]);
	}
	fn snd_pcm_status_set_audio_htstamp_config(
		obj: *mut alsa::snd_pcm_status_t,
		config: *mut alsa::snd_pcm_audio_tstamp_config_t,
	) {
		get(obj).audio = ((*config).type_requested(), (*config).report_delay());
	}
	fn snd_pcm_status_get_delay(obj: *const alsa::snd_pcm_status_t) -> SFrames {
		get(obj).delay
	}
	fn snd_pcm_status_get_avail(obj: *const alsa::snd_pcm_status_t) -> UFrames {
		get(obj).avail
	}

	fn snd_card_next(card: *mut c_int) -> c_int {
		code(call("snd_card_next").map(|fault| {
			card.write(match (fault, card.read()) {
				(Some(Fault::Value(value)), _) => value,
				(_, -1) => 0,
				(_, 0) => 3,
				_ => -1,
			});
			0
		}))
	}
	fn snd_card_get_index(name: *const c_char) -> c_int {
		code(call("snd_card_get_index").and_then(|_| match CStr::from_ptr(name).to_bytes() {
			b"0" | b"Mock" => Ok(0),
			_ => Err(ENODEV),
		}))
	}
	fn snd_card_get_name(card: c_int, name: *mut *mut c_char) -> c_int {
		code(call("snd_card_get_name").and_then(|fault| {
			if !matches!(card, 0 | 3) {
				return Err(ENODEV);
			}
			name.write(allocate(c"Mock", fault));
			Ok(0)
		}))
	}
	fn snd_card_get_longname(card: c_int, name: *mut *mut c_char) -> c_int {
		code(call("snd_card_get_longname").and_then(|fault| {
			if !matches!(card, 0 | 3) {
				return Err(ENODEV);
			}
			name.write(allocate(c"Mock at nowhere", fault));
			Ok(0)
		}))
	}

	fn snd_ctl_open(ctl: *mut *mut alsa::snd_ctl_t, name: *const c_char, _mode: c_int) -> c_int {
		if CStr::from_ptr(name) != c"hw:0" {
			return -ENOENT;
		}
		create("snd_ctl_open", ctl, Ctl)
	}
	fn snd_ctl_close(ctl: *mut alsa::snd_ctl_t) -> c_int {
		free(ctl);
		0
	}
	fn snd_ctl_pcm_next_device(ctl: *mut alsa::snd_ctl_t, device: *mut c_int) -> c_int {
		get(ctl);
		code(call("snd_ctl_pcm_next_device").map(|fault| {
			device.write(match (fault, device.read()) {
				(Some(Fault::Value(value)), _) => value,
				(_, -1) => 0,
				(_, 0) => 2,
				_ => -1,
			});
			0
		}))
	}
	fn snd_ctl_pcm_info(ctl: *mut alsa::snd_ctl_t, info: *mut alsa::snd_pcm_info_t) -> c_int {
		get(ctl);
		code(call("snd_ctl_pcm_info").and_then(|_| {
			let info = get(info);
			match (info.device, info.stream) {
				(0, alsa::SND_PCM_STREAM_PLAYBACK) | (2, alsa::SND_PCM_STREAM_CAPTURE) if info.subdevice == 0 => Ok(0),
				(0 | 2, _) if info.subdevice == 0 => Err(ENOENT),
				_ => Err(ENXIO),
			}
		}))
	}

	fn snd_device_name_hint(card: c_int, iface: *const c_char, hints: *mut *mut *mut c_void) -> c_int {
		code(call("snd_device_name_hint").and_then(|fault| {
			if CStr::from_ptr(iface) != c"pcm" || !matches!(card, -1 | 0) {
				return Err(EINVAL);
			}
			if let Some(Fault::Null) = fault {
				hints.write(ptr::null_mut());
				return Ok(0);
			}
			let mut list: HintList = [ptr::null_mut(); HINTS.len() + 1];
			for (slot, hint) in list.iter_mut().zip(HINTS) {
				*slot = Box::into_raw(Box::new(hint)).cast();
			}
			let list = Box::into_raw(Box::new(list));
			DRIVER.with_borrow_mut(|driver| driver.live.insert(list.addr(), HINT_KIND));
			hints.write(list.cast());
			Ok(0)
		}))
	}
	fn snd_device_name_free_hint(hints: *mut *mut c_void) -> c_int {
		// The real function takes a null list too.
		if hints.is_null() {
			return 0;
		}
		let kind = DRIVER.with_borrow_mut(|driver| driver.live.remove(&hints.addr()));
		assert_eq!(kind, Some(HINT_KIND), "freed {hints:?}, which is no live hint list");
		for hint in *Box::from_raw(hints.cast::<HintList>()) {
			if !hint.is_null() {
				drop(Box::from_raw(hint.cast::<[Option<&CStr>; 3]>()));
			}
		}
		0
	}
	fn snd_device_name_get_hint(hint: *const c_void, id: *const c_char) -> *mut c_char {
		let [name, description, direction] = *hint.cast::<[Option<&CStr>; 3]>();
		let text = match CStr::from_ptr(id).to_bytes() {
			b"NAME" => name,
			b"DESC" => description,
			b"IOID" => direction,
			_ => None,
		};
		match (call("snd_device_name_get_hint"), text) {
			(Ok(fault), Some(text)) => allocate(text, fault),
			_ => ptr::null_mut(),
		}
	}
}

#[cfg(test)]
mod test;
