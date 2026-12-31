use std::fs;
use std::path::{Path, PathBuf};

/// Returns a list of devices currently known to the system
///
/// # Example
///
/// ```
/// use kodecs_v4l::context;
/// for dev in context::enum_devices() {
///     print!("{}{}", dev.index(), dev.name().unwrap());
/// }
/// ```
pub fn enum_devices() -> Vec<Node> {
	let mut devices = Vec::new();

	let entries = fs::read_dir("/dev");
	if let Ok(entries) = entries {
		for dentry in entries {
			let dentry = match dentry {
				Ok(dentry) => dentry,
				Err(_) => continue,
			};

			// Skips names like `video-foo` that `Node::index` can't number.
			if dentry.file_name().to_str().is_some_and(|name| index(name).is_some()) {
				devices.push(Node::new(dentry.path()));
			}
		}
	}

	devices
}

/// The `N` of a device node named exactly `videoN`, as the kernel names it.
///
/// Any other name, such as `video0_bak2` or `video01`, would find another node's
/// sysfs entry.
fn index(name: &str) -> Option<usize> {
	let digits = name.strip_prefix("video")?;
	// `parse` also takes a sign and leading zeros, which the kernel never writes.
	let canonical = digits.bytes().all(|byte| byte.is_ascii_digit()) && (digits == "0" || !digits.starts_with('0'));
	digits.parse().ok().filter(|_| canonical)
}

/// Represents a video4linux device node
pub struct Node {
	/// Device node path
	path: PathBuf,
}

impl Node {
	pub(crate) fn new<P: AsRef<Path>>(path: P) -> Self {
		Node {
			path: PathBuf::from(path.as_ref()),
		}
	}

	/// Returns the absolute path of the device node
	pub fn path(&self) -> &Path {
		&self.path
	}

	/// Returns the index of the device node: the `N` in its `videoN` file name
	///
	/// # Panics
	///
	/// If the file name isn't `videoN`; nodes from [`enum_devices`] always have an
	/// index.
	pub fn index(&self) -> usize {
		self.path
			.file_name()
			.and_then(|name| index(name.to_str()?))
			.expect("device node name has no index")
	}

	/// Returns name of the device by parsing its sysfs entry
	pub fn name(&self) -> Option<String> {
		let index = index(self.path.file_name()?.to_str()?)?;
		let name = fs::read_to_string(format!("/sys/class/video4linux/video{index}/name")).ok()?;
		Some(name.trim().to_string())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn index_reads_only_kernel_names() {
		for index in [0, 1, 9, 10, 12, 255, usize::MAX] {
			assert_eq!(super::index(&format!("video{index}")), Some(index));
		}
		for name in [
			"",
			"video",
			"video-foo",
			"video-foo1",
			"video0_bak2",
			"video1 ",
			"video+1",
			"video01",
			"video00",
			"video\u{661}",
			"Video1",
			"myvideo1",
			"1",
			"video99999999999999999999999",
		] {
			assert_eq!(index(name), None, "{name:?}");
		}
	}
}
