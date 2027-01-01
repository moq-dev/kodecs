// Each output owns one reference to a hardware surface. Never keep more
// than the SPS reorder depth between calls, even when the caller is slow.
pub(crate) struct Order<T> {
	held: Vec<(u64, T)>,
	last: Option<u64>,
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
	pub fn push(&mut self, time: u64, frame: T, depth: usize) -> Vec<T> {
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

	/// Whether a random access picture at this time starts a new timeline. Every picture decoded
	/// before an AVC IDR or HEVC IRAP (H.265 7.4.2.2) is presented before it, whether already released
	/// or still held.
	pub fn restarts(&self, time: u64) -> bool {
		// Every held picture is at or after the last one released.
		let latest = self.held.last().map(|&(pts, _)| pts).or(self.last);
		latest.is_some_and(|latest| time < latest)
	}

	/// Release every held picture and start a new timeline.
	pub fn restart(&mut self) -> Vec<T> {
		self.last = None;
		self.held.drain(..).map(|(_, frame)| frame).collect()
	}

	pub fn finish(self) -> Vec<T> {
		self.held.into_iter().map(|(_, frame)| frame).collect()
	}
}
