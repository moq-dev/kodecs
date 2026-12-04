//! The ITU-T H.264.1 conformance streams in kodecs-h264's scope, and checking a decoder's output
//! against their reference output bit for bit.
//!
//! The archives are listed by URL and sha256 in `/inputs.txt` rather than committed, and
//! `just fetch` downloads them into the shared input cache.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use crate::{AccessUnits, Decoder, Error, Result, access_units};

/// One conformance stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream {
	/// The stream's name, its archive's on the ITU's conformance site, such as `BA1_Sony_D`.
	pub name: &'static str,
	/// The bitstream's name in the archive.
	pub bitstream: &'static str,
	/// The reference output's name in the archive: every picture, in output order, as I420.
	pub reference: &'static str,
}

/// Every conformance stream in scope: progressive, 8-bit, 4:2:0, up to High profile, with one
/// slice group.
pub fn streams() -> Vec<Stream> {
	include_str!("../conformance.txt")
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("conformance.txt lines have three fields");
			Stream {
				name: next(),
				bitstream: next(),
				reference: next(),
			}
		})
		.collect()
}

/// The stream named `name`.
pub fn stream(name: &str) -> Option<Stream> {
	streams().into_iter().find(|stream| stream.name == name)
}

/// Where `just fetch` keeps input `name` of `/inputs.txt`: `<cache>/<sha256>`, under
/// `${XDG_CACHE_HOME:-~/.cache}/kodecs`, as the justfile computes it.
fn input(name: &str) -> Result<PathBuf> {
	let sha256 = include_str!("../../inputs.txt")
		.lines()
		.filter(|line| !line.starts_with('#'))
		.map(|line| line.split_whitespace())
		.find_map(|mut fields| (fields.next() == Some(name)).then(|| fields.next()).flatten())
		.ok_or_else(|| Error::Missing(format!("inputs.txt lists no {name}")))?;
	let cache = match std::env::var_os("XDG_CACHE_HOME") {
		Some(dir) if !dir.is_empty() => PathBuf::from(dir),
		_ => std::env::home_dir()
			.ok_or_else(|| Error::Missing("no home directory for the input cache".into()))?
			.join(".cache"),
	};
	Ok(cache.join("kodecs").join(sha256))
}

/// A conformance archive.
#[derive(Debug, Clone)]
pub struct Archive {
	/// The stream it holds.
	pub stream: Stream,
	/// Where it is kept.
	pub path: PathBuf,
}

impl Archive {
	/// Opens `stream`'s archive, input `h264-<name>`, where `just fetch` downloaded it.
	pub fn open(stream: Stream) -> Result<Self> {
		let path = input(&format!("h264-{}", stream.name))?.join("archive.zip");
		if !path.is_file() {
			return Err(Error::Missing(format!(
				"{} is missing: run `just fetch`",
				path.display()
			)));
		}
		Ok(Self { stream, path })
	}

	/// The bitstream.
	pub fn bitstream(&self) -> Result<Vec<u8>> {
		self.read(self.stream.bitstream)
	}

	/// The reference output: every picture, in output order, as I420.
	pub fn reference(&self) -> Result<Vec<u8>> {
		self.read(self.stream.reference)
	}

	/// Decodes the bitstream with `decoder`, failing on the first picture that differs from the
	/// reference output, and returns how many pictures matched.
	pub fn check(&self, decoder: &mut dyn Decoder) -> Result<usize> {
		let stream = self.bitstream()?;
		let units = access_units(&stream, true)?;
		self.entry(self.stream.reference, |reference| {
			Ok(compare(&stream, &units, decoder, &mut BufReader::new(reference)))
		})?
	}

	fn read(&self, name: &str) -> Result<Vec<u8>> {
		let mut bytes = Vec::new();
		self.entry(name, |entry| entry.read_to_end(&mut bytes).map(drop))?;
		Ok(bytes)
	}

	fn entry<T>(
		&self,
		name: &str,
		read: impl FnOnce(&mut zip::read::ZipFile<'_, File>) -> std::io::Result<T>,
	) -> Result<T> {
		let zip = |source| Error::Zip {
			path: self.path.clone(),
			source,
		};
		let file = File::open(&self.path).map_err(|source| io(&self.path, source))?;
		let mut archive = zip::ZipArchive::new(file).map_err(zip)?;
		let mut entry = archive.by_name(name).map_err(zip)?;
		read(&mut entry).map_err(|source| io(&self.path.join(name), source))
	}
}

/// Decodes every access unit and compares each picture, in output order, with the next one the
/// reference holds.
fn compare(stream: &[u8], units: &AccessUnits, decoder: &mut dyn Decoder, reference: &mut impl Read) -> Result<usize> {
	let mut pictures = 0;
	let mut expected = Vec::new();
	let mut next = |decoder: &mut dyn Decoder, pictures: &mut usize| -> Result<bool> {
		let Some(picture) = decoder.receive()? else {
			return Ok(false);
		};
		// The reference holds no sizes, so check each picture's against its access unit's SPS,
		// which the reference's layout then confirms.
		let unit = usize::try_from(picture.id).ok().and_then(|id| units.0.get(id));
		let want = unit.and_then(|unit| unit.size);
		if want != Some((picture.width, picture.height)) {
			return Err(Error::Mismatch {
				picture: *pictures,
				detail: format!(
					"output {}x{} for access unit {}, whose SPS crops to {want:?}",
					picture.width, picture.height, picture.id
				),
			});
		}
		expected.resize(picture.i420_len(), 0);
		let read = read_full(reference, &mut expected).map_err(|source| io(Path::new("reference"), source))?;
		if read < expected.len() {
			// Past the last access unit the decoder output too many; before it, the reference
			// holds too few.
			return Err(if *pictures >= units.0.len() {
				Error::Count {
					decoded: *pictures + 1,
					expected: units.0.len(),
				}
			} else {
				Error::Mismatch {
					picture: *pictures,
					detail: "the reference output ends before it".into(),
				}
			});
		}

		let mut at = 0;
		for index in 0..3 {
			let (width, _) = picture.size(index);
			for (y, row) in picture.rows(index).enumerate() {
				let want = &expected[at..at + width];
				if let Some(x) = row.iter().zip(want).position(|(got, want)| got != want) {
					return Err(Error::Mismatch {
						picture: *pictures,
						detail: format!(
							"plane {index} of {}x{} first differs at ({x}, {y}): {} where the reference has {}",
							picture.width, picture.height, row[x], want[x]
						),
					});
				}
				at += width;
			}
		}
		*pictures += 1;
		Ok(true)
	};

	for (id, au) in units.iter(stream).enumerate() {
		decoder.send(au, id as u64)?;
		while next(decoder, &mut pictures)? {}
	}
	decoder.flush()?;
	while next(decoder, &mut pictures)? {}

	// Every access unit codes one picture, since the streams hold frames only.
	if pictures != units.0.len() {
		return Err(Error::Count {
			decoded: pictures,
			expected: units.0.len(),
		});
	}
	let mut rest = Vec::new();
	reference
		.read_to_end(&mut rest)
		.map_err(|source| io(Path::new("reference"), source))?;
	if !rest.is_empty() {
		return Err(Error::Mismatch {
			picture: pictures,
			detail: format!(
				"the reference output holds {} bytes past the last access unit's picture",
				rest.len()
			),
		});
	}
	Ok(pictures)
}

fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
	let mut filled = 0;
	while filled < buf.len() {
		match reader.read(&mut buf[filled..])? {
			0 => break,
			n => filled += n,
		}
	}
	Ok(filled)
}

fn io(path: &Path, source: std::io::Error) -> Error {
	Error::Io {
		path: path.to_path_buf(),
		source,
	}
}
