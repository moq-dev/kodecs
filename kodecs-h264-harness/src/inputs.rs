//! Hash-pinned H.264 inputs in `/inputs/`, downloaded by `just fetch` into the shared cache.

use std::path::PathBuf;

use crate::{Error, Result};

/// One input: its name, sha256, and URL.
pub(crate) struct Input {
	pub name: &'static str,
	pub sha256: &'static str,
	pub url: &'static str,
}

/// Every H.264 input, including benchmark clips and their sources.
pub(crate) fn all() -> impl Iterator<Item = Input> {
	[
		include_str!("../../inputs/h264-conformance.txt"),
		include_str!("../../inputs/h264-clips.txt"),
		include_str!("../../inputs/h264-sources.txt"),
	]
	.into_iter()
	.flat_map(str::lines)
	.filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
	.map(|line| {
		let mut fields = line.split_whitespace();
		let mut next = || fields.next().expect("input manifest lines have three fields");
		Input {
			name: next(),
			sha256: next(),
			url: next(),
		}
	})
}

/// The input named `name`.
pub(crate) fn find(name: &str) -> Result<Input> {
	all()
		.find(|input| input.name == name)
		.ok_or_else(|| Error::Missing(format!("no input manifest lists {name}")))
}

impl Input {
	/// Prefer the workspace copy staged by `just fetch-tests` for the sandbox.
	pub fn dir(&self) -> Result<PathBuf> {
		if self.name.starts_with("h264-")
			&& let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR")
		{
			let staged = PathBuf::from(dir).join("../.inputs").join(self.sha256);
			if staged.is_dir() {
				return Ok(staged);
			}
		}
		cached(self.sha256)
	}

	/// The file `just fetch` keeps in [`dir`](Self::dir), failing if it has not.
	pub fn file(&self, name: &str) -> Result<PathBuf> {
		file(self.dir()?.join(name))
	}
}

/// Where `just fetch` keeps the input with this hash.
pub(crate) fn cached(sha256: &str) -> Result<PathBuf> {
	let cache = match std::env::var_os("XDG_CACHE_HOME") {
		Some(dir) if !dir.is_empty() => PathBuf::from(dir),
		_ => std::env::home_dir()
			.ok_or_else(|| Error::Missing("no home directory for the input cache".into()))?
			.join(".cache"),
	};
	Ok(cache.join("kodecs").join(sha256))
}

/// The path, failing if `just fetch` has not kept a file there.
pub(crate) fn file(path: PathBuf) -> Result<PathBuf> {
	if !path.is_file() {
		return Err(Error::Missing(format!(
			"{} is missing: run `just fetch`",
			path.display()
		)));
	}
	Ok(path)
}
