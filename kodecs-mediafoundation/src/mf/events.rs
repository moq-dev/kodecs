//! Events of an asynchronous MFT, waited for with a bound.
use super::win;
use crate::Error;
use std::{
	sync::mpsc::{RecvTimeoutError, Sender, channel},
	time::Duration,
};
use windows::Win32::{
	Foundation::E_NOTIMPL,
	Media::MediaFoundation::{
		IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFMediaEvent, IMFMediaEventGenerator,
		MF_E_NO_EVENTS_AVAILABLE, MF_EVENT_FLAG_NO_WAIT,
	},
};
// `implement` expands to paths into this crate.
use windows_core::{Ref, implement};

/// Silence after which an MFT is stuck, as in `kodecs-mediacodec`.
pub(super) const STALL: Duration = Duration::from_secs(10);

/// The longest single wait. Summing short ones, rather than reading a clock, keeps
/// a suspended machine from looking like a stuck MFT.
const SLICE: Duration = Duration::from_millis(100);

/// Hands the result of `BeginGetEvent` to the thread waiting for it.
#[implement(IMFAsyncCallback)]
struct Callback(Sender<Ready>);

struct Ready(IMFAsyncResult);

// SAFETY: Media Foundation calls back on its own multithreaded-apartment threads,
// and `Com` puts the waiting thread in that apartment too, whose threads share
// interface pointers directly.
unsafe impl Send for Ready {}

impl IMFAsyncCallback_Impl for Callback_Impl {
	fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
		// Documented as the way to ask for the defaults.
		Err(E_NOTIMPL.into())
	}

	fn Invoke(&self, result: Ref<IMFAsyncResult>) -> windows::core::Result<()> {
		// The waiting thread may have given up.
		let _ = self.0.send(Ready(result.ok()?.clone()));
		Ok(())
	}
}

/// The calls an MFT forwards to the event queue inside it. Tests drive a bare queue.
pub(super) trait Events {
	fn try_get(&self) -> windows::core::Result<IMFMediaEvent>;
	fn begin(&self, callback: &IMFAsyncCallback) -> windows::core::Result<()>;
	fn end(&self, result: &IMFAsyncResult) -> windows::core::Result<IMFMediaEvent>;
}

macro_rules! events {
	($interface:ty, $no_wait:expr) => {
		impl Events for $interface {
			fn try_get(&self) -> windows::core::Result<IMFMediaEvent> {
				// SAFETY: the interface is live.
				unsafe { self.GetEvent($no_wait) }
			}

			fn begin(&self, callback: &IMFAsyncCallback) -> windows::core::Result<()> {
				// SAFETY: the interface is live and takes its own reference to the callback.
				unsafe { self.BeginGetEvent(callback, None) }
			}

			fn end(&self, result: &IMFAsyncResult) -> windows::core::Result<IMFMediaEvent> {
				// SAFETY: the interface and result are live. It refuses a foreign result.
				unsafe { self.EndGetEvent(result) }
			}
		}
	};
}

events!(IMFMediaEventGenerator, MF_EVENT_FLAG_NO_WAIT);
#[cfg(test)]
events!(
	windows::Win32::Media::MediaFoundation::IMFMediaEventQueue,
	MF_EVENT_FLAG_NO_WAIT.0
);

/// Take an event if one is queued.
pub(super) fn poll(events: &impl Events) -> Result<Option<IMFMediaEvent>, Error> {
	match events.try_get() {
		Ok(event) => Ok(Some(event)),
		Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
		Err(error) => Err(win("poll encoder events")(error)),
	}
}

/// Block for one event, failing after `limit` without one. The request then stays
/// pending, so the session has to end.
pub(super) fn wait(events: &impl Events, limit: Duration) -> Result<IMFMediaEvent, Error> {
	if let Some(event) = poll(events)? {
		return Ok(event);
	}
	let (sender, receiver) = channel();
	let callback: IMFAsyncCallback = Callback(sender).into();
	events.begin(&callback).map_err(win("wait for the encoder"))?;
	drop(callback);
	let mut silent = Duration::ZERO;
	while silent < limit {
		match receiver.recv_timeout(SLICE) {
			Ok(Ready(result)) => return events.end(&result).map_err(win("wait for the encoder")),
			Err(RecvTimeoutError::Timeout) => silent += SLICE,
			Err(RecvTimeoutError::Disconnected) => return Err(Error::Driver("the encoder dropped a request")),
		}
	}
	Err(Error::Driver("the encoder stopped responding"))
}
