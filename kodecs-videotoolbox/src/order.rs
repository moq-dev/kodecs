// Each output owns one reference to a hardware surface. Never keep more
// than the SPS reorder depth between calls, even when the caller is slow.
pub(crate) struct Order<T> {
	held: Vec<(i64, T)>,
	last: Option<i64>,
}

impl<T> Order<T> {
	pub fn new() -> Self {
		Self {
			held: Vec::new(),
			last: None,
		}
	}

	/// Hold a picture and release those past the reorder depth. One that arrives
	/// after a later picture was released leaves at once: its place is gone, but
	/// the pictures that reference it still decode.
	pub fn push(&mut self, time: i64, frame: T, depth: usize) -> Vec<T> {
		if self.last.is_some_and(|last| time < last) {
			return vec![frame];
		}
		let at = self.held.partition_point(|(pts, _)| *pts <= time);
		self.held.insert(at, (time, frame));
		let ready = self.held.len().saturating_sub(depth);
		if ready > 0 {
			self.last = Some(self.held[ready - 1].0);
		}
		self.held.drain(..ready).map(|(_, frame)| frame).collect()
	}

	/// Restart presentation ordering when a random-access timestamp moves back.
	/// Any pictures held from the previous timeline are released before the new
	/// timeline begins. Returns None on the same timeline.
	pub fn restart_if_earlier(&mut self, time: i64) -> Option<Vec<T>> {
		if self.last.is_some_and(|last| time < last) {
			self.last = None;
			Some(self.held.drain(..).map(|(_, frame)| frame).collect())
		} else {
			None
		}
	}

	pub fn finish(self) -> Vec<T> {
		self.held.into_iter().map(|(_, frame)| frame).collect()
	}
}
