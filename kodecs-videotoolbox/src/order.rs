//! The core keeps timestamps in the same order as these surface handles.
use crate::{Error, api};
use std::collections::VecDeque;

pub(crate) struct Order<T> {
	held: Vec<T>,
	ready: VecDeque<T>,
	timeline: api::Timeline,
}

impl<T> Order<T> {
	pub fn new() -> Self {
		Self {
			held: Vec::new(),
			ready: VecDeque::new(),
			timeline: api::Timeline::new(),
		}
	}

	/// Reserve before the first submission. A restart can release the entire
	/// 16-picture DPB as well as every picture in the pipeline.
	pub fn prepare(&mut self, depth: usize) -> Result<(), Error> {
		self.held
			.try_reserve_exact(17 - self.held.len())
			.map_err(|_| Error::OutOfMemory)?;
		let limit = depth.checked_add(16).ok_or(Error::OutOfMemory)?;
		self.ready
			.try_reserve_exact(limit - self.ready.len())
			.map_err(|_| Error::OutOfMemory)
	}

	pub fn ready(&self) -> usize {
		self.ready.len()
	}

	pub fn receive(&mut self) -> Option<T> {
		self.ready.pop_front()
	}

	pub fn release(&mut self, restart: bool, time: u64, frame: Option<T>, depth: usize) {
		if restart {
			self.flush();
		}
		if let Some(frame) = frame {
			let (at, count) = self.timeline.push(time, depth);
			self.held.insert(at, frame);
			self.ready.extend(self.held.drain(..count));
		}
	}

	pub fn flush(&mut self) {
		self.timeline = api::Timeline::new();
		self.ready.extend(self.held.drain(..));
	}

	#[cfg(test)]
	pub fn push(&mut self, time: u64, frame: T, depth: usize) -> Vec<T> {
		self.prepare(1).unwrap();
		self.release(false, time, Some(frame), depth);
		self.ready.drain(..).collect()
	}

	#[cfg(test)]
	pub fn restart(&mut self) -> Vec<T> {
		self.flush();
		self.ready.drain(..).collect()
	}

	#[cfg(test)]
	pub fn finish(self) -> Vec<T> {
		self.held
	}
}
