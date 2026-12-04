//! The hash-pinned inputs `/inputs.txt` lists, which `just fetch` downloads into the shared input
//! cache.

use std::path::PathBuf;

use crate::{Error, Result};

/// One input: its name, sha256, and URL.
pub(crate) struct Input {
	pub name: &'static str,
	pub sha256: &'static str,
	pub url: &'static str,
}

/// Every input `/inputs.txt` lists.
pub(crate) fn all() -> impl Iterator<Item = Input> {
	include_str!("../../inputs.txt")
		.lines()
		.filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("inputs.txt lines have three fields");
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
		.ok_or_else(|| Error::Missing(format!("inputs.txt lists no {name}")))
}

impl Input {
	/// Where `just fetch` keeps it: `<cache>/<sha256>`, under `${XDG_CACHE_HOME:-~/.cache}/kodecs`,
	/// as the justfile computes it.
	pub fn dir(&self) -> Result<PathBuf> {
		let cache = match std::env::var_os("XDG_CACHE_HOME") {
			Some(dir) if !dir.is_empty() => PathBuf::from(dir),
			_ => std::env::home_dir()
				.ok_or_else(|| Error::Missing("no home directory for the input cache".into()))?
				.join(".cache"),
		};
		Ok(cache.join("kodecs").join(self.sha256))
	}

	/// The file `just fetch` keeps in [`dir`](Self::dir), failing if it has not.
	pub fn file(&self, name: &str) -> Result<PathBuf> {
		let path = self.dir()?.join(name);
		if !path.is_file() {
			return Err(Error::Missing(format!(
				"{} is missing: run `just fetch`",
				path.display()
			)));
		}
		Ok(path)
	}
}
