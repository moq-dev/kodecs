//! Only the Rust session can own surfaces. The core keeps the timestamps
//! in the same order and tells us exactly which handles to move.
use crate::{Error, api};

pub(crate) struct Order<T> {
	held: Vec<T>,
	timeline: api::Timeline,
}

impl<T> Order<T> {
	pub fn new() -> Self {
		Self {
			held: Vec::new(),
			timeline: api::Timeline::new(),
		}
	}

	pub fn restarts(&self, time: u64) -> bool {
		self.timeline.restarts(time)
	}

	/// Reserve for the largest possible release before submitting the picture.
	/// No allocation may fail once a callback has delivered a surface.
	pub fn prepare(&mut self) -> Result<Vec<T>, Error> {
		self.held.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
		let mut ready = Vec::new();
		ready.try_reserve(self.held.len() + 1).map_err(|_| Error::OutOfMemory)?;
		Ok(ready)
	}

	pub fn release(&mut self, ready: &mut Vec<T>, restart: bool, time: u64, frame: Option<T>, depth: usize) {
		if restart {
			self.timeline = api::Timeline::new();
			ready.append(&mut self.held);
		}
		if let Some(frame) = frame {
			let (at, count) = self.timeline.push(time, depth);
			self.held.insert(at, frame);
			ready.extend(self.held.drain(..count));
		}
	}

	pub fn finish(self) -> Vec<T> {
		self.held
	}

	#[cfg(test)]
	pub fn push(&mut self, time: u64, frame: T, depth: usize) -> Vec<T> {
		let mut ready = self.prepare().unwrap();
		self.release(&mut ready, false, time, Some(frame), depth);
		ready
	}

	#[cfg(test)]
	pub fn restart(&mut self) -> Vec<T> {
		let mut ready = self.prepare().unwrap();
		self.release(&mut ready, true, 0, None, 0);
		ready
	}
}
