//! Every in-scope conformance stream against its reference output, with no decoder: kodecs-h264's
//! parser splits the stream into access units and sizes each picture by its SPS's cropping, and
//! the reference must hold exactly those pictures. The comparison itself is checked by tampering
//! with what it is given. Then kodecs-h264's decoder against every stream.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};

use kodecs_h264_harness::conformance::{self, Archive};
use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_harness::{AccessUnits, Decoder, Error, Picture, Plane, Result, access_units, in_baseline, in_scope};

/// A stand-in decoder that outputs, once flushed, one picture per access unit in decode order,
/// sized as the splitter found its SPS crops it, and filled from the reference output.
///
/// Its samples match the reference by construction, so [`Archive::check`] passes only when the
/// reference holds as many bytes as those pictures. Decode order stands in for output order
/// because only the sizes are compared, and none of the streams changes size within a coded
/// video sequence.
struct Replay {
	units: AccessUnits,
	reference: Vec<u8>,
	/// The ids sent, in decode order.
	pending: VecDeque<u64>,
	flushed: bool,
	/// Bytes of the reference output already replayed.
	at: usize,
	picture: Vec<u8>,
}

impl Replay {
	fn new(archive: &Archive) -> Result<Self> {
		Ok(Self {
			units: access_units(&archive.bitstream()?, true)?,
			reference: archive.reference()?,
			pending: VecDeque::new(),
			flushed: false,
			at: 0,
			picture: Vec::new(),
		})
	}
}

impl Decoder for Replay {
	fn send(&mut self, _au: &[u8], id: u64) -> Result<()> {
		self.pending.push_back(id);
		Ok(())
	}

	fn flush(&mut self) -> Result<()> {
		self.flushed = true;
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		if !self.flushed {
			return Ok(None);
		}
		let Some(id) = self.pending.pop_front() else {
			return Ok(None);
		};
		let (width, height) = self.units.0[id as usize]
			.size
			.ok_or_else(|| Error::Unsupported("an access unit with no parsed slice".into()))?;
		let (luma, chroma) = (width * height, width.div_ceil(2) * height.div_ceil(2));
		// Past the reference's end the picture is zeros, which the check reports as one the
		// reference lacks.
		let end = (self.at + luma + 2 * chroma).min(self.reference.len());
		self.picture.clear();
		self.picture.extend_from_slice(&self.reference[self.at.min(end)..end]);
		self.picture.resize(luma + 2 * chroma, 0);
		self.at += luma + 2 * chroma;

		let (y, uv) = self.picture.split_at(luma);
		let (u, v) = uv.split_at(chroma);
		let stride = width.div_ceil(2);
		Ok(Some(Picture {
			id,
			width,
			height,
			planes: [
				Plane { data: y, stride: width },
				Plane { data: u, stride },
				Plane { data: v, stride },
			],
		}))
	}
}

fn archive(name: &str) -> Archive {
	let stream = conformance::stream(name).unwrap_or_else(|| panic!("{name} is a conformance stream"));
	Archive::open(stream).unwrap_or_else(|err| panic!("{name}: {err}"))
}

/// Every stream is in scope, and splits into access units whose pictures, sized by their SPSes,
/// are exactly the reference output.
#[test]
fn streams() {
	each(|archive| {
		// conformance.txt's scope and `in_scope` agree.
		if !in_scope(&archive.bitstream()?) {
			return Err(Error::Unsupported("out of kodecs-h264's scope".into()));
		}
		archive.check(&mut Replay::new(archive)?).map(drop)
	});
}

/// kodecs-h264's decoder matches every stream that keeps to its tools ([`in_baseline`]) bit
/// for bit, and refuses every other with `Unsupported`, so a stream it starts decoding fails
/// this until `in_baseline` takes it in.
#[test]
fn kodecs() {
	each(|archive| {
		let result = archive.check(&mut Kodecs::new());
		match (in_baseline(&archive.bitstream()?), result) {
			(true, result) => result.map(drop),
			(false, Err(Error::Decoder(err)))
				if err.downcast_ref::<kodecs_h264::Error>() == Some(&kodecs_h264::Error::Unsupported) =>
			{
				Ok(())
			}
			(false, Ok(pictures)) => Err(Error::Unsupported(format!(
				"decoded all {pictures} pictures, though outside `in_baseline`"
			))),
			(false, Err(err)) => Err(err),
		}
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
	let tampered = |change, drop_last| Tampered::new(Replay::new(&archive).unwrap(), change, drop_last);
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
