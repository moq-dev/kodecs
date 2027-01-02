//! The decoder's state over any session, which tests and the fuzzer drive without hardware.

use crate::api::{self, Action, Rasl};
use crate::order::Order;
use crate::{AccessUnit, Codec, Error, ParameterSets, Range};

/// A synchronous decoder of one sequence.
pub(crate) trait Session: Sized {
	type Picture;

	/// Open for complete parameter sets whose SPS declares this range.
	fn open(codec: Codec, sets: &ParameterSets, range: Range) -> Result<Self, Error>;

	/// Decode one length-prefixed picture, or `None` if it was dropped.
	fn submit(&mut self, sample: &[u8], timestamp: u64) -> Result<Option<Self::Picture>, Error>;
}

pub(crate) struct Stream<S: Session> {
	codec: Codec,
	low_delay: bool,
	parameters: ParameterSets,
	/// The open session and its reorder depth.
	session: Option<(S, usize)>,
	order: Order<S::Picture>,
	rasl: Rasl,
}

impl<S: Session> Stream<S> {
	pub fn new(codec: Codec, low_delay: bool) -> Self {
		Self {
			codec,
			low_delay,
			parameters: ParameterSets::new(codec),
			session: None,
			order: Order::new(),
			rasl: Rasl {
				skip: false,
				ended: false,
			},
		}
	}

	/// Decode one access unit and return the pictures now ready. An error returns none, so it must
	/// leave every picture already decoded in `order`.
	pub fn decode(&mut self, data: &[u8], timestamp: u64) -> Result<Vec<S::Picture>, Error> {
		// Put back only on success, so an error or a panic drops the session.
		let mut session = self.session.take();
		let unit = AccessUnit::parse(self.codec, data)?;
		// Validate before replacement. A hardware refusal, unlike an allocation
		// failure, still commits the new parameter sets.
		let description = unit.parameters.describe(self.low_delay)?;
		let previous = self.parameters.replace(unit.parameters)?;
		if previous.is_some() {
			session = None;
		}
		let restart = unit.keyframe && self.order.restarts(timestamp);
		let before = self.rasl;
		let action = api::advance(&mut self.rasl, unit.picture, session.is_some(), restart);
		let result = (|| {
			let (mut active, depth) = match action {
				Action::Ignore => {
					self.session = session;
					return Ok(Vec::new());
				}
				Action::NeedKey => return Err(Error::Bitstream("expected random access at sequence start")),
				Action::Open => {
					let (depth, range) = match description {
						Some(info) => info,
						None => self
							.parameters
							.describe(self.low_delay)?
							.ok_or(Error::Bitstream("missing SPS"))?,
					};
					(S::open(self.codec, &self.parameters, range)?, depth)
				}
				Action::Submit => session.ok_or(Error::Closed)?,
			};
			let mut ready = self.order.prepare()?;
			let picture = active.submit(&unit.sample, timestamp)?;
			self.order.release(&mut ready, restart, timestamp, picture, depth);
			self.session = Some((active, depth));
			Ok(ready)
		})();
		if matches!(result, Err(Error::OutOfMemory)) {
			self.rasl = before;
			if let Some(previous) = previous {
				self.parameters = previous;
			}
		}
		result
	}

	pub fn finish(self) -> Vec<S::Picture> {
		self.order.finish()
	}
}

#[cfg(test)]
mod test;
