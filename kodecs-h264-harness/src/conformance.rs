//! The ITU-T H.264.1 conformance streams in kodecs-h264's scope, and checking a decoder's output
//! against their reference output bit for bit.
//!
//! The archives are listed by URL and sha256 in `/inputs/h264-conformance.txt` rather than committed, and
//! `just fetch` downloads them into the shared input cache.

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use rawzip::CompressionMethod;

use crate::{AccessUnits, Decoder, Error, Result, access_units, inputs};

#[cfg(test)]
mod test;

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

impl Stream {
	/// Each output picture's access unit, counted from 0 in decoding order, in output order, as
	/// FFmpeg outputs them: the stream's line in `order.txt`, where `a-b` lists `a` to `b`.
	pub fn order(&self) -> Vec<usize> {
		let name = self.name;
		let line = include_str!("../order.txt")
			.lines()
			.find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
			.unwrap_or_else(|| panic!("order.txt has a line for {name}"));
		let number = |text: &str| -> usize {
			text.parse()
				.unwrap_or_else(|_| panic!("order.txt's {name} line holds numbers, not {text:?}"))
		};
		let order: Vec<usize> = line
			.split_whitespace()
			.flat_map(|token| match token.split_once('-') {
				Some((first, last)) => number(first)..=number(last),
				None => number(token)..=number(token),
			})
			.collect();
		// A permutation of 0..N, so matching it exactly makes the output ids a bijection.
		let mut seen = vec![false; order.len()];
		for &id in &order {
			let seen = seen.get_mut(id).filter(|seen| !**seen);
			*seen.unwrap_or_else(|| panic!("order.txt's {name} line lists {id} twice or past its end")) = true;
		}
		order
	}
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
		let path = inputs::find(&format!("h264-{}", stream.name))?.file("archive.zip")?;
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
	/// reference output or is tagged with another access unit's id than `Stream::order` lists,
	/// and returns how many pictures matched.
	pub fn check(&self, decoder: &mut dyn Decoder) -> Result<usize> {
		let stream = self.bitstream()?;
		let units = access_units(&stream, true)?;
		let order = self.stream.order();
		assert_eq!(
			order.len(),
			units.0.len(),
			"order.txt lists a picture for each of {}'s access units",
			self.stream.name
		);
		self.entry(self.stream.reference, |reference| {
			Ok(compare(
				&stream,
				&units,
				&order,
				decoder,
				&mut BufReader::new(reference),
			))
		})?
	}

	/// Checks a decoder against already unpacked stream and reference bytes.
	pub fn check_loaded(&self, stream: &[u8], reference: &[u8], decoder: &mut dyn Decoder) -> Result<usize> {
		let units = access_units(stream, true)?;
		let order = self.stream.order();
		assert_eq!(
			order.len(),
			units.0.len(),
			"order.txt lists a picture for each of {}'s access units",
			self.stream.name
		);
		compare(stream, &units, &order, decoder, &mut Cursor::new(reference))
	}

	fn read(&self, name: &str) -> Result<Vec<u8>> {
		let mut bytes = Vec::new();
		self.entry(name, |entry| entry.read_to_end(&mut bytes).map(drop))?;
		Ok(bytes)
	}

	fn entry<T>(&self, name: &str, read: impl FnOnce(&mut dyn Read) -> std::io::Result<T>) -> Result<T> {
		entry(&self.path, name, |path| path == name.as_bytes(), read)
	}
}

/// The bitstream of an H.265 conformance archive, the only `.bit` or `.bin` in the input with this hash, where
/// `just fetch` downloaded it.
pub fn h265_bitstream(sha256: &str) -> Result<Vec<u8>> {
	let path = inputs::file(inputs::cached(sha256)?.join("archive.zip"))?;
	let mut bytes = Vec::new();
	entry(&path, "of a bitstream", is_h265_bitstream, |entry| {
		entry.read_to_end(&mut bytes).map(drop)
	})?;
	Ok(bytes)
}

/// The MD5s of an H.265 conformance archive, lowercase, in its text files: of the reference output, as I420 in output
/// order, and often of the bitstream too. The files have no common name or format.
pub fn h265_md5s(sha256: &str) -> Result<Vec<String>> {
	/// The longest text file read. Encoder logs are longer, and hash each picture instead.
	const MAX_TEXT: u64 = 20_000;
	let path = inputs::file(inputs::cached(sha256)?.join("archive.zip"))?;
	let mut md5s = Vec::new();
	entries::<()>(
		&path,
		|name, size| size < MAX_TEXT && !is_h265_bitstream(name),
		|entry| {
			let mut bytes = Vec::new();
			entry.read_to_end(&mut bytes)?;
			md5s.extend(
				bytes
					.split(|byte| !byte.is_ascii_alphanumeric())
					.filter(|word| word.len() == 32 && word.iter().all(u8::is_ascii_hexdigit))
					.map(|word| String::from_utf8_lossy(word).to_ascii_lowercase()),
			);
			Ok(ControlFlow::Continue(()))
		},
	)?;
	Ok(md5s)
}

fn is_h265_bitstream(name: &[u8]) -> bool {
	(name.ends_with(b".bit") || name.ends_with(b".bin")) && !name.starts_with(b"__MACOSX/")
}

/// Reads the first entry of an archive whose path matches, named `name` in errors.
fn entry<T>(
	archive_path: &Path,
	name: &str,
	matches: impl Fn(&[u8]) -> bool,
	read: impl FnOnce(&mut dyn Read) -> std::io::Result<T>,
) -> Result<T> {
	let mut read = Some(read);
	entries(
		archive_path,
		|path, _| matches(path),
		|entry| {
			let read = read.take().expect("the first entry ends it");
			read(entry).map(ControlFlow::Break)
		},
	)?
	.ok_or_else(|| Error::Missing(format!("{} has no entry {name}", archive_path.display())))
}

/// Reads the entries of an archive whose path and size match, until `read` breaks.
fn entries<T>(
	archive_path: &Path,
	matches: impl Fn(&[u8], u64) -> bool,
	mut read: impl FnMut(&mut dyn Read) -> std::io::Result<ControlFlow<T>>,
) -> Result<Option<T>> {
	let zip = |source| Error::Zip {
		path: archive_path.to_path_buf(),
		source,
	};
	let file = File::open(archive_path).map_err(|source| io(archive_path, source))?;
	let mut buffer = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
	let archive = rawzip::ZipArchive::from_file(file, &mut buffer).map_err(zip)?;
	let mut entries = archive.entries(&mut buffer);
	while let Some(header) = entries.next_entry().map_err(zip)? {
		let name = header.file_path();
		if !matches(name.as_bytes(), header.uncompressed_size_hint()) {
			continue;
		}
		let path = archive_path.join(String::from_utf8_lossy(name.as_bytes()).as_ref());
		if header.flags().is_encrypted() {
			return Err(io(&path, std::io::Error::other("encrypted ZIP entry")));
		}
		let entry = archive.get_entry(header.wayfinder()).map_err(zip)?;
		// Every caller reads to EOF on success, so rawzip verifies the size and CRC.
		let read = match header.compression_method() {
			CompressionMethod::STORE => read(&mut entry.verifying_reader(entry.reader())),
			CompressionMethod::DEFLATE => {
				let decoder = flate2::read::DeflateDecoder::new(entry.reader());
				read(&mut entry.verifying_reader(decoder))
			}
			method => Err(std::io::Error::other(format!("unsupported ZIP compression {method:?}"))),
		};
		if let ControlFlow::Break(value) = read.map_err(|source| io(&path, source))? {
			return Ok(Some(value));
		}
	}
	Ok(None)
}

/// Decodes every access unit and compares each picture, in output order, with the next one the
/// reference holds, and its id with the next one `order` lists.
fn compare(
	stream: &[u8],
	units: &AccessUnits,
	order: &[usize],
	decoder: &mut dyn Decoder,
	reference: &mut impl Read,
) -> Result<usize> {
	let mut pictures = 0;
	let mut expected = Vec::new();
	let mut next = |decoder: &mut dyn Decoder, pictures: &mut usize| -> Result<bool> {
		let Some(picture) = decoder.receive()? else {
			return Ok(false);
		};
		// The samples alone pass a decoder that tags every picture alike, or swaps two pictures'
		// ids, on a stream whose pictures share a size.
		if let Some(&want) = order.get(*pictures)
			&& usize::try_from(picture.id) != Ok(want)
		{
			return Err(Error::Mismatch {
				picture: *pictures,
				detail: format!("output id {}, where FFmpeg outputs access unit {want}", picture.id),
			});
		}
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
