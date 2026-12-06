//! kodecs-h264's decoder against every conformance stream, and the comparison itself, checked
//! by tampering with what it is given.

use std::sync::atomic::{AtomicUsize, Ordering};

use kodecs_h264_harness::conformance::{self, Archive};
use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_harness::{Decoder, Error, Picture, Plane, Result, access_units, in_main};

fn archive(name: &str) -> Archive {
	let stream = conformance::stream(name).unwrap_or_else(|| panic!("{name} is a conformance stream"));
	Archive::open(stream).unwrap_or_else(|err| panic!("{name}: {err}"))
}

/// kodecs-h264's decoder matches every stream that keeps to its tools ([`in_main`]) bit
/// for bit, and refuses every other with `Unsupported`, so a stream it starts decoding fails
/// this until `in_main` takes it in.
#[test]
fn kodecs() {
	each(|archive| {
		let result = archive.check(&mut Kodecs::new());
		match (in_main(&archive.bitstream()?), result) {
			(true, result) => result.map(drop),
			(false, Err(Error::Decoder(err)))
				if err.downcast_ref::<kodecs_h264::Error>() == Some(&kodecs_h264::Error::Unsupported) =>
			{
				Ok(())
			}
			(false, Ok(pictures)) => Err(Error::Unsupported(format!(
				"decoded all {pictures} pictures, though outside `in_main`"
			))),
			(false, Err(err)) => Err(err),
		}
	});
}

/// kodecs-h264's decoder fed each access unit in pieces, as packets off a network arrive,
/// decodes every stream it decodes whole bit for bit. Each stream takes one of three sizes,
/// picked by its name, to keep the check's cost near one whole decode: a byte at a time, which
/// splits every macroblock, a few bytes at a time, and an RTP packet's worth, which splits slices.
#[test]
fn packets() {
	each(|archive| {
		if !in_main(&archive.bitstream()?) {
			return Ok(());
		}
		let pick = archive.stream.name.bytes().map(usize::from).sum::<usize>() % 3;
		let size = [1, 7, 1200][pick];
		archive.check(&mut Kodecs::packets(size)).map(drop)
	});
}

/// BA1_FT_C, whose pictures hold several slices each, decodes the same as the base layer of an
/// SVC stream: with a prefix unit before each slice and an extension slice after it, it splits
/// strictly into as many access units, and kodecs-h264 outputs the same pictures.
#[test]
fn layered() {
	let stream = archive("BA1_FT_C").bitstream().unwrap();
	let (mut layered, mut slices) = (Vec::new(), 0);
	let mut rest = stream.as_slice();
	while let Some(nal) = kodecs_h264::split_annex_b(&mut rest, stream.len()).unwrap() {
		let slice = matches!(nal.first().map(|first| first & 0x1f), Some(1 | 5));
		if slice {
			slices += 1;
			// A prefix unit: its header, the SVC extension, and a stop bit.
			layered.extend_from_slice(&[0, 0, 0, 1, 0x6e, 0xc0, 0x80, 0x07, 0x80]);
		}
		layered.extend_from_slice(&[0, 0, 0, 1]);
		layered.extend_from_slice(nal);
		if slice {
			// An SVC extension slice's header, its extension, and a byte.
			layered.extend_from_slice(&[0, 0, 0, 1, 0x74, 0xc0, 0x80, 0x07, 0x80]);
		}
	}
	// Access units, and each picture's id and samples.
	let decode = |stream: &[u8]| {
		let units = access_units(stream, true).unwrap();
		let mut decoder = Kodecs::new();
		let mut pictures = Vec::new();
		let mut drain = |decoder: &mut Kodecs| {
			while let Some(picture) = decoder.receive().unwrap() {
				let mut i420 = Vec::new();
				picture.write_i420(&mut i420);
				pictures.push((picture.id, i420));
			}
		};
		for (id, au) in units.iter(stream).enumerate() {
			decoder.send(au, id as u64).unwrap();
			drain(&mut decoder);
		}
		decoder.flush().unwrap();
		drain(&mut decoder);
		(units.0.len(), pictures)
	};
	let want = decode(&stream);
	assert!(
		want.0 < slices,
		"BA1_FT_C has {slices} slices in {} access units",
		want.0
	);
	assert_eq!(decode(&layered), want);
}

/// Runs `check` on every stream, spread over the cores, and fails listing each it fails.
fn each(check: impl Fn(&Archive) -> Result<()> + Sync) {
	let streams = conformance::streams();
	// Inflating every archive dominates, so spread the streams over the cores.
	let next = AtomicUsize::new(0);
	let workers = std::thread::available_parallelism().map_or(1, usize::from);
	let mut failed: Vec<String> = std::thread::scope(|scope| {
		let workers: Vec<_> = (0..workers)
			.map(|_| {
				scope.spawn(|| {
					let mut failed = Vec::new();
					while let Some(&stream) = streams.get(next.fetch_add(1, Ordering::Relaxed)) {
						if let Err(err) = Archive::open(stream).and_then(|archive| check(&archive)) {
							failed.push(format!("{}: {err}", stream.name));
						}
					}
					failed
				})
			})
			.collect();
		workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
	});
	failed.sort();
	assert!(failed.is_empty(), "{} streams:\n{}", failed.len(), failed.join("\n"));
}

/// A picture's id, size, and planes, packed.
type Owned = (u64, usize, usize, [Vec<u8>; 3]);

/// A decoder with one sample of one picture changed, or its last picture dropped.
struct Tampered<D> {
	inner: D,
	/// The output picture whose first chroma sample to change, if any.
	change: Option<usize>,
	drop_last: bool,
	pictures: usize,
	/// The last picture the inner decoder output, held back until the next shows it was not the
	/// last.
	held: Option<Owned>,
	/// The picture `receive` last returned.
	out: Option<Owned>,
	flushed: bool,
}

impl<D> Tampered<D> {
	fn new(inner: D, change: Option<usize>, drop_last: bool) -> Self {
		Self {
			inner,
			change,
			drop_last,
			pictures: 0,
			held: None,
			out: None,
			flushed: false,
		}
	}
}

impl<D: Decoder> Decoder for Tampered<D> {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		self.inner.send(au, id)
	}

	fn flush(&mut self) -> Result<()> {
		self.flushed = true;
		self.inner.flush()
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		self.out = loop {
			let next = self.inner.receive()?.map(|picture| {
				let planes = [0, 1, 2].map(|index| picture.rows(index).flatten().copied().collect::<Vec<_>>());
				(picture.id, picture.width, picture.height, planes)
			});
			match next {
				Some(mut next) => {
					if self.change == Some(self.pictures) {
						next.3[1][0] ^= 1;
					}
					self.pictures += 1;
					// The first picture stays held until another shows it was not the last.
					if let Some(previous) = self.held.replace(next) {
						break Some(previous);
					}
				}
				None if self.flushed && !self.drop_last => break self.held.take(),
				None => break None,
			}
		};
		Ok(self.out.as_ref().map(|(id, width, height, planes)| Picture {
			id: *id,
			width: *width,
			height: *height,
			planes: [0, 1, 2].map(|index| Plane {
				data: &planes[index],
				stride: if index == 0 { *width } else { width.div_ceil(2) },
			}),
		}))
	}
}

/// The check catches one changed sample, naming its picture, and a missing last picture.
#[test]
fn tampered() {
	let archive = archive("BA1_Sony_D");
	let tampered = |change, drop_last| Tampered::new(Kodecs::new(), change, drop_last);
	assert_eq!(archive.check(&mut tampered(None, false)).unwrap(), 17);
	match archive.check(&mut tampered(Some(5), false)) {
		Err(Error::Mismatch { picture: 5, .. }) => {}
		other => panic!("expected picture 5 to differ, got {other:?}"),
	}
	match archive.check(&mut tampered(None, true)) {
		Err(Error::Count {
			decoded: 16,
			expected: 17,
		}) => {}
		other => panic!("expected a missing picture, got {other:?}"),
	}
}
