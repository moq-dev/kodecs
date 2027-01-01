//! The decoder's state over any session, which tests and the fuzzer drive without hardware.

use crate::framing::Rasl;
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
			rasl: Rasl::default(),
		}
	}

	/// Decode one access unit and return the pictures now ready. An error returns none, so it must
	/// leave every picture already decoded in `order`.
	pub fn decode(&mut self, data: &[u8], timestamp: u64) -> Result<Vec<S::Picture>, Error> {
		// Put back only on success, so an error or a panic drops the session.
		let mut session = self.session.take();
		let unit = AccessUnit::parse(self.codec, data)?;
		// Refuse an unusable SPS before it replaces the current one.
		if unit.parameters.has_sequence() {
			unit.parameters.sequence()?;
		}
		if self.parameters.update(unit.parameters.clone())? {
			session = None;
		}
		let restart = unit.keyframe && self.order.restarts(timestamp);
		let skip = self.rasl.skips(&unit, session.is_none() || restart);
		let mut ready = Vec::new();
		if unit.has_picture && !skip {
			let (mut active, depth) = match session {
				Some(session) => session,
				None if unit.keyframe => {
					let (depth, range) = self.parameters.sequence()?;
					let depth = if self.low_delay { 0 } else { depth };
					(S::open(self.codec, &self.parameters, range)?, depth)
				}
				None => return Err(Error::Bitstream("expected random access at sequence start")),
			};
			let picture = active.submit(&unit.sample, timestamp)?;
			// Nothing below can fail, so pictures may leave the order.
			if restart {
				ready = self.order.restart();
			}
			if let Some(picture) = picture {
				ready.extend(self.order.push(timestamp, picture, depth));
			}
			session = Some((active, depth));
		}
		self.session = session;
		Ok(ready)
	}

	pub fn finish(self) -> Vec<S::Picture> {
		self.order.finish()
	}
}

#[cfg(test)]
mod test;
