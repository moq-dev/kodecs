//! Decoder sessions and presentation order, also driven without hardware by the fuzzer.
use crate::api::{self, Action, Rasl};
use crate::config::DEFAULT_DEPTH;
use crate::order::Order;
use crate::sink::Sink;
use crate::{AccessUnit, Codec, Error, ParameterSets, Range};
use std::{ffi::c_void, num::NonZeroUsize};

pub(crate) trait Session: Sized {
	type Picture: Send;
	fn open(codec: Codec, sets: &ParameterSets, range: Range, depth: usize) -> Result<Self, Error>;
	fn sink(&self) -> &Sink<Range, Self::Picture>;
	fn submit(&mut self, sample: &[u8], time: u64, token: *mut c_void) -> Result<(), Error>;
	/// Fence callbacks on success and invalidate before returning on failure.
	fn wait(&mut self) -> Result<(), Error>;
}

pub(crate) struct Stream<S: Session> {
	codec: Codec,
	low_delay: bool,
	depth: NonZeroUsize,
	parameters: ParameterSets,
	/// The open session and the sequence's presentation reorder depth.
	session: Option<(S, usize)>,
	order: Order<S::Picture>,
	latest: Option<u64>,
	/// A sequence replacement can discover a callback failure belonging
	/// to the old session. Report it without rejecting the new access unit.
	deferred: Option<Error>,
	rasl: Rasl,
}

impl<S: Session> Stream<S> {
	pub fn new(codec: Codec, low_delay: bool) -> Self {
		Self {
			codec,
			low_delay,
			depth: DEFAULT_DEPTH,
			parameters: ParameterSets::new(codec),
			session: None,
			order: Order::new(),
			latest: None,
			deferred: None,
			rasl: Rasl {
				skip: false,
				ended: false,
			},
		}
	}

	#[cfg(any(test, target_vendor = "apple"))]
	pub fn set_pipeline_depth(&mut self, depth: NonZeroUsize) -> Result<(), Error> {
		if self.session.is_some() || self.order.ready() != 0 || self.deferred.is_some() {
			return Err(Error::Active);
		}
		self.depth = depth;
		Ok(())
	}

	pub fn submit(&mut self, data: &[u8], time: u64) -> Result<(), Error> {
		if self.deferred.is_some() {
			return Err(Error::Full);
		}
		let ready = self.order.ready();
		if self
			.session
			.as_ref()
			.map_or(ready >= self.depth.get(), |(s, _)| s.sink().full(ready))
		{
			return Err(Error::Full);
		}
		let result = self.submit_unit(data, time);
		if result.is_err() {
			self.close();
		}
		result
	}

	fn submit_unit(&mut self, data: &[u8], time: u64) -> Result<(), Error> {
		let unit = AccessUnit::parse(self.codec, data)?;
		let description = unit.parameters.describe(self.low_delay)?;
		let previous = self.parameters.replace(unit.parameters)?;
		let mut rasl = self.rasl;
		let mut latest = self.latest;
		let result = (|| {
			if previous.is_some() {
				self.close();
			}
			let (next, restart) = api::submitted(latest, time, unit.keyframe);
			match api::advance(&mut rasl, unit.picture, self.session.is_some(), restart) {
				Action::Ignore => return Ok(()),
				Action::NeedKey => return Err(Error::Bitstream("expected random access at sequence start")),
				Action::Open => {
					let (reorder, range) = match description {
						Some(info) => info,
						None => self
							.parameters
							.describe(self.low_delay)?
							.ok_or(Error::Bitstream("missing SPS"))?,
					};
					self.order.prepare(self.depth.get())?;
					let session = S::open(self.codec, &self.parameters, range, self.depth.get())?;
					self.session = Some((session, reorder));
				}
				Action::Submit => {}
			}
			latest = Some(next);
			let (session, _) = self.session.as_mut().ok_or(Error::Closed)?;
			let (token, _) = session.sink().reserve(time, Some((unit.picture, restart)), false)?;
			if let Err(error) = session.submit(&unit.sample, time, token) {
				session.sink().reject(token);
				return Err(error);
			}
			Ok(())
		})();
		if matches!(result, Err(Error::OutOfMemory)) {
			if let Some(previous) = previous {
				self.parameters = previous;
			}
		} else {
			self.rasl = rasl;
		}
		if result.is_ok() {
			self.latest = latest;
		}
		result
	}

	/// Read in submission order. An error fences the remaining batch so we
	/// can recover at a later accepted keyframe without trusting its predecessors.
	fn collect(&mut self, mut fenced: bool) -> Result<(), Error> {
		let Some((session, depth)) = &mut self.session else {
			return Ok(());
		};
		let mut failure = if fenced { session.wait().err() } else { None };
		let mut invalid = failure.is_some();
		let mut recovery = api::Recovery {
			lost: false,
			skip_rasl: false,
		};
		loop {
			let output = match session.sink().take(fenced) {
				Ok(Some(output)) => output,
				Ok(None) => break,
				Err(error) => {
					// An unmatched callback has no submission at which to recover.
					failure.get_or_insert(error);
					invalid = true;
					if !fenced {
						fenced = true;
						let _ = session.wait();
					}
					continue;
				}
			};
			let Some((picture, restart)) = output.decode else {
				continue;
			}; // rejected synchronously
			let frame = match output.frame {
				Ok(frame) => {
					let keep = api::recover(&mut recovery, picture, false, frame.is_some());
					frame.filter(|_| keep)
				}
				Err(error) => {
					failure.get_or_insert(error);
					api::recover(&mut recovery, picture, true, false);
					if !fenced {
						fenced = true;
						invalid = session.wait().is_err();
					}
					None
				}
			};
			// A failed restart still separates the old timeline from a retry.
			self.order.release(restart, output.time, frame, *depth);
		}
		if invalid || recovery.lost {
			self.session = None;
		} else if recovery.skip_rasl {
			self.rasl.skip = true;
		}
		failure.map_or(Ok(()), Err)
	}

	fn close(&mut self) {
		if let Err(error) = self.collect(true) {
			self.deferred = Some(error);
		}
		self.session = None;
	}

	pub fn receive(&mut self) -> Result<Option<S::Picture>, Error> {
		if let Some(error) = self.deferred.take() {
			return Err(error);
		}
		self.collect(false)?;
		Ok(self.order.receive())
	}

	pub fn flush(&mut self) -> Result<(), Error> {
		let result = self.collect(true);
		self.order.flush();
		// Keep the last submitted PTS. A backward CRA after draining still
		// starts a random-access sequence and must suppress leading RASLs.
		result
	}
}

#[cfg(test)]
mod test;
