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
			let file_name = dentry.file_name();
			if file_name
				.to_str()
				.is_some_and(|name| name.starts_with("video") && index(name).is_some())
			{
				devices.push(Node::new(dentry.path()));
			}
		}
	}

	devices
}

/// The digits in a device node's file name, as a number.
fn index(name: &str) -> Option<usize> {
	name.chars()
		.filter(char::is_ascii_digit)
		.collect::<String>()
		.parse()
		.ok()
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

	/// Returns the index of the device node: the digits in its file name
	///
	/// # Panics
	///
	/// If the file name has no digits or isn't UTF-8; nodes from
	/// [`enum_devices`] always have an index.
	pub fn index(&self) -> usize {
		self.path
			.file_name()
			.and_then(|name| index(name.to_str()?))
			.expect("device node name has no index")
	}

	/// Returns name of the device by parsing its sysfs entry
	pub fn name(&self) -> Option<String> {
		let index = index(self.path.file_name()?.to_str()?)?;
		let path = format!("{}{}{}", "/sys/class/video4linux/video", index, "/name");
		let name = fs::read_to_string(path);
		match name {
			Ok(name) => Some(name.trim().to_string()),
			Err(_) => None,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn index_needs_digits() {
		assert_eq!(index("video0"), Some(0));
		assert_eq!(index("video12"), Some(12));
		assert_eq!(index("video-foo"), None);
		assert_eq!(index("video99999999999999999999999"), None);
	}
}
