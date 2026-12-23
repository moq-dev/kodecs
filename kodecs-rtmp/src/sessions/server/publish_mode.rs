/// The type of publishing being performed or requested
#[derive(Eq, PartialEq, Clone, Copy, Debug)]
pub enum PublishMode {
	/// Live data is being published without recording it in a file
	Live,

	/// Record the stream in a new file, overwriting any existing recording.
	Record,

	/// Append to the existing recording, or create a recording if none exists.
	Append,
}

impl PublishMode {
	/// The mode a `publish` command names, in any case.
	pub(crate) fn parse(name: &str) -> Option<Self> {
		[("live", Self::Live), ("record", Self::Record), ("append", Self::Append)]
			.into_iter()
			.find_map(|(known, mode)| known.eq_ignore_ascii_case(name).then_some(mode))
	}
}
