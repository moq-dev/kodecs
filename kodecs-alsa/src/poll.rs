//! Owned poll descriptors for configured ALSA streams.
use super::error::*;
use crate::pcm::RawPcm;
use bitflags::bitflags;
pub use libc::pollfd;
use std::time::Duration;

bitflags! {
	/// `poll(2)` event bits.
	#[repr(transparent)]
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Flags: ::libc::c_short {
		/// `POLLIN`: data can be read.
		const IN  = ::libc::POLLIN;
		/// `POLLPRI`: urgent data can be read.
		const PRI = ::libc::POLLPRI;
		/// `POLLOUT`: data can be written.
		const OUT = ::libc::POLLOUT;
		/// `POLLERR`: an error occurred, such as an xrun.
		const ERR = ::libc::POLLERR;
		/// `POLLHUP`: the device hung up.
		const HUP = ::libc::POLLHUP;
		/// `POLLNVAL`: the descriptor is not open.
		const NVAL = ::libc::POLLNVAL;
	}
}

/// The complete descriptor set for one installed stream. Create it with
/// [`Stream::poll_fds`](crate::pcm::Stream::poll_fds).
///
/// Use [`Self::poll`] or wait on [`Self::as_mut_slice`] in an external loop and
/// translate the returned events with [`Self::revents`].
pub struct PollFds<'a> {
	pcm: &'a RawPcm,
	fds: Vec<pollfd>,
}

impl<'a> PollFds<'a> {
	pub(crate) fn new(pcm: &'a RawPcm) -> Result<Self> {
		let count = acheck!(snd_pcm_poll_descriptors_count(pcm.0))?;
		if count == 0 {
			return Err(Error::unsupported("no PCM poll descriptors"));
		}
		let mut fds = vec![
			pollfd {
				fd: -1,
				events: 0,
				revents: 0
			};
			count as usize
		];
		let filled = acheck!(snd_pcm_poll_descriptors(pcm.0, fds.as_mut_ptr(), count as u32))?;
		if filled != count {
			return Err(Error::unsupported("incomplete PCM poll descriptors"));
		}
		Ok(Self { pcm, fds })
	}

	/// Borrow all descriptors for external polling. Only update `revents`.
	pub fn as_mut_slice(&mut self) -> &mut [pollfd] {
		&mut self.fds
	}

	/// Translate events from the last poll into ALSA readiness. Use [`Flags::contains`]
	/// because plugins can include unnamed bits such as `POLLRDNORM`.
	pub fn revents(&mut self) -> Result<Flags> {
		let mut events = 0;
		// The buffer length came from a positive C int and never changes after filling.
		let code = unsafe {
			crate::loaded().snd_pcm_poll_descriptors_revents(
				self.pcm.0,
				self.fds.as_mut_ptr(),
				self.fds.len() as u32,
				&mut events,
			)
		};
		from_code("snd_pcm_poll_descriptors_revents", code)?;
		Ok(revents_flags(events))
	}

	/// Wait for readiness using [`poll`]. Returns empty flags on timeout or
	/// when the plugin reports no stream events after a wakeup.
	pub fn poll(&mut self, timeout: Option<Duration>) -> Result<Flags> {
		if poll(&mut self.fds, timeout)? == 0 {
			return Ok(Flags::empty());
		}
		self.revents()
	}
}

fn revents_flags(events: libc::c_ushort) -> Flags {
	Flags::from_bits_retain(events as libc::c_short)
}

pub(crate) fn timeout_ms(timeout: Option<Duration>) -> Result<i32> {
	match timeout {
		None => Ok(-1),
		Some(duration) => i32::try_from(duration.as_nanos().div_ceil(1_000_000)).map_err(|_| Error::invalid("timeout")),
	}
}

/// Wait until a descriptor has events, returning the number with nonzero `revents`.
/// `None` waits forever. Fractional milliseconds round up, and waits over
/// `i32::MAX` milliseconds fail with `EINVAL`. Zero means the timeout elapsed.
pub fn poll(fds: &mut [pollfd], timeout: Option<Duration>) -> Result<usize> {
	let timeout = timeout_ms(timeout)?;
	let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
	if result < 0 {
		Err(Error::new(
			"poll",
			std::io::Error::last_os_error().raw_os_error().unwrap(),
		))
	} else {
		Ok(result as usize)
	}
}

#[cfg(test)]
mod test;
