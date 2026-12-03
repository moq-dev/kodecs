pub mod traits;

pub mod mmap;

/// Whether a stream is running, and what userspace holds while it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
	/// Not streaming: every buffer is userspace's, none of them queued.
	Stopped,
	/// Streaming, but `next` has yet to queue the capture buffers.
	Started,
	/// Streaming. `held` is whether userspace holds the buffer at
	/// `arena_index`, so the next frame queues it back first. A dequeue that
	/// timed out holds none.
	Streaming { held: bool },
}

/// A poll timeout in milliseconds, saturating at the longest one `poll` takes.
pub(crate) fn timeout_ms(duration: std::time::Duration) -> i32 {
	i32::try_from(duration.as_millis()).unwrap_or(i32::MAX)
}

/// The first `vivid` node streaming `flag`, found by driver name rather than a
/// fixed `/dev/videoN`. A host without one fails the test.
#[cfg(test)]
pub(crate) fn vivid_node(flag: crate::capability::Flags) -> crate::Device {
	use crate::capability::Flags;

	let mut nodes = crate::context::enum_devices();
	nodes.sort_by_key(crate::context::Node::index);
	nodes
		.into_iter()
		.find_map(|node| {
			let device = crate::Device::with_path(node.path()).ok()?;
			let caps = device.query_caps().ok()?;
			(caps.driver == "vivid" && caps.capabilities.contains(flag | Flags::STREAMING)).then_some(device)
		})
		.expect("no vivid node; load it with `sudo modprobe vivid`")
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;

	#[test]
	fn timeout_saturates() {
		assert_eq!(timeout_ms(Duration::from_millis(250)), 250);
		assert_eq!(timeout_ms(Duration::from_millis(i32::MAX as u64)), i32::MAX);
		assert_eq!(timeout_ms(Duration::from_millis(i32::MAX as u64 + 1)), i32::MAX);
		assert_eq!(timeout_ms(Duration::MAX), i32::MAX);
	}
}
