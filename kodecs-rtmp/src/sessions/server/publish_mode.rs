/// The type of publishing being performed or requested
#[derive(Eq, PartialEq, Clone, Debug)]
pub enum PublishMode {
	/// Live data is being published without recording it in a file
	Live,

	/// Record the stream in a new file, overwriting any existing recording.
	Record,

	/// Append to the existing recording, or create a recording if none exists.
	Append,
}
