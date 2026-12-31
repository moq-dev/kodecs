//! kodecs-h265's software decoder against FFmpeg's, over whole streams: the size, the samples and the output order of every
//! picture. FFmpeg decodes strictly, so it also checks its own samples against the hashes that a stream has of them.

use std::collections::VecDeque;
use std::fmt;

use kodecs_h264_harness::{Decoder as _, Picture};
use kodecs_h265::{DecodeError, DecodedPicture, Decoder, PlaneRef, Units, au_boundary};
use md5::{Digest, Md5};

use crate::ffmpeg::Ffmpeg;

/// The byte budget: larger than any NAL unit of a test stream.
const MAX_BYTES: usize = 1 << 26;

/// Why a comparison ended early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
	/// Either decoder refuses the stream, or lost a picture of it.
	Refused(String),
	/// They decode a picture to different samples.
	Samples(String),
	/// They output different pictures, or in a different order.
	Order(String),
}

impl fmt::Display for Failure {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Refused(what) => write!(f, "refused: {what}"),
			Self::Samples(what) => write!(f, "samples differ: {what}"),
			Self::Order(what) => write!(f, "order differs: {what}"),
		}
	}
}

/// The access units of an Annex B stream (7.4.2.4.4), without higher layers.
///
/// # Errors
///
/// It says what is wrong with the framing.
pub fn access_units(stream: &[u8]) -> Result<Vec<Vec<u8>>, Failure> {
	let refused = |err: kodecs_h265::ParseError| Failure::Refused(err.to_string());
	let mut units = Units::new(stream);
	let mut all = vec![Vec::new()];
	let mut has_slice = false;
	while let Some(nalu) = units.next(MAX_BYTES).map_err(refused)? {
		if nalu.layer() != 0 {
			continue;
		}
		let (starts, is_slice) = au_boundary(nalu.data()).map_err(refused)?;
		if starts && has_slice {
			all.push(Vec::new());
			has_slice = false;
		}
		has_slice |= is_slice;
		let last = all.last_mut().expect("there is always one");
		last.extend([0, 0, 0, 1]);
		last.extend(nalu.data());
	}
	Ok(all)
}

/// An access unit with its VPSs, SPSs and PPSs first, in that order. FFmpeg refuses a PPS before its
/// SPS, which the specification allows as long as both come before a slice activates them (7.4.2.4.2).
fn sets_in_order(access_unit: &[u8]) -> Result<Vec<u8>, Failure> {
	let mut units = Units::new(access_unit);
	let mut all = Vec::new();
	while let Some(nalu) = units.next(MAX_BYTES).map_err(|err| Failure::Refused(err.to_string()))? {
		all.push(nalu);
	}
	// Stable, so of several with one id the last still wins.
	all.sort_by_key(|nalu| match nalu.kind() {
		// The access unit delimiter stays in front.
		35 => 0,
		kind @ 32..=34 => kind,
		_ => u8::MAX,
	});
	Ok(all
		.iter()
		.flat_map(|nalu| [&[0, 0, 0, 1], nalu.data()].concat())
		.collect())
}

/// A copy of a picture that FFmpeg output.
struct Theirs {
	id: u64,
	size: (usize, usize),
	/// The samples and the stride of each plane.
	planes: [(Vec<u8>, usize); 3],
}

impl Theirs {
	fn new(picture: &Picture<'_>) -> Self {
		Self {
			id: picture.id,
			size: (picture.width, picture.height),
			planes: std::array::from_fn(|i| (picture.planes[i].data.to_vec(), picture.planes[i].stride)),
		}
	}
}

/// Pictures that only one of the decoders output so far.
#[derive(Default)]
struct Pending {
	ours: VecDeque<DecodedPicture>,
	theirs: VecDeque<Theirs>,
	compared: usize,
}

impl Pending {
	fn receive(&mut self, decoder: &mut Decoder, ffmpeg: &mut Ffmpeg) -> Result<(), Failure> {
		while let Some(picture) = decoder.next_picture() {
			self.ours.push_back(picture.clone());
		}
		while let Some(picture) = ffmpeg
			.receive()
			.map_err(|err| Failure::Refused(format!("FFmpeg: {err}")))?
		{
			self.theirs.push_back(Theirs::new(&picture));
		}
		while !self.ours.is_empty() && !self.theirs.is_empty() {
			let (ours, theirs) = (self.ours.pop_front(), self.theirs.pop_front());
			let (ours, theirs) = ours.zip(theirs).expect("neither is empty");
			let at = self.compared;
			if ours.tag() != theirs.id {
				return Err(Failure::Order(format!(
					"output {at} is of access unit {}, but FFmpeg's of {}",
					ours.tag(),
					theirs.id
				)));
			}
			check(&ours, &theirs)
				.map_err(|what| Failure::Samples(format!("output {at}, access unit {}: {what}", theirs.id)))?;
			self.compared += 1;
		}
		Ok(())
	}
}

fn check(ours: &DecodedPicture, theirs: &Theirs) -> Result<(), String> {
	let size = (ours.width(), ours.height());
	if size != theirs.size {
		return Err(format!("{size:?}, but FFmpeg's is {:?}", theirs.size));
	}
	let planes = ours.planes();
	for ((name, ours), (theirs, stride)) in [("Y", planes.y), ("Cb", planes.cb), ("Cr", planes.cr)]
		.into_iter()
		.zip(&theirs.planes)
	{
		for (y, (ours, theirs)) in ours.rows().zip(theirs.chunks(*stride)).enumerate() {
			if let Some(x) = ours.iter().zip(theirs).position(|(a, b)| a != b) {
				return Err(format!(
					"{name} at {x}, {y} is {}, but FFmpeg has {}",
					ours[x], theirs[x]
				));
			}
		}
	}
	Ok(())
}

/// The samples of every picture that kodecs-h265 outputs, one after another as I420, in one MD5.
///
/// # Errors
///
/// It says what the decoder refuses, or why it lost a picture.
pub fn md5(access_units: &[Vec<u8>]) -> Result<[u8; 16], DecodeError> {
	let mut decoder = Decoder::new();
	let mut md5 = Md5::new();
	let mut receive = |decoder: &mut Decoder| {
		while let Some(picture) = decoder.next_picture() {
			let planes = picture.planes();
			for row in [planes.y, planes.cb, planes.cr].into_iter().flat_map(PlaneRef::rows) {
				md5.update(row);
			}
		}
	};
	for (id, access_unit) in access_units.iter().enumerate() {
		if let Some(err) = decoder.decode_access_unit(access_unit, id as u64)?.lost {
			return Err(err);
		}
		receive(&mut decoder);
	}
	decoder.flush();
	receive(&mut decoder);
	Ok(md5.finalize().into())
}

/// Decodes `stream` with both and returns how many pictures they output, all the same.
///
/// # Errors
///
/// It describes the first difference, or what either fails on.
pub fn compare(stream: &[u8]) -> Result<usize, Failure> {
	let refused = |id: usize, what: String| Failure::Refused(format!("access unit {id}: {what}"));
	let mut decoder = Decoder::new();
	let mut ffmpeg = Ffmpeg::h265_strict().map_err(|err| Failure::Refused(err.to_string()))?;
	let mut pending = Pending::default();
	for (id, access_unit) in access_units(stream)?.iter().enumerate() {
		let unit = decoder
			.decode_access_unit(access_unit, id as u64)
			.map_err(|err| refused(id, err.to_string()))?;
		if let Some(err) = unit.lost {
			return Err(refused(id, format!("lost: {err}")));
		}
		ffmpeg
			.send(&sets_in_order(access_unit)?, id as u64)
			.map_err(|err| refused(id, format!("FFmpeg: {err}")))?;
		pending.receive(&mut decoder, &mut ffmpeg)?;
	}
	decoder.flush();
	ffmpeg
		.flush()
		.map_err(|err| Failure::Refused(format!("FFmpeg: {err}")))?;
	pending.receive(&mut decoder, &mut ffmpeg)?;
	if let Some(ours) = pending.ours.front() {
		return Err(Failure::Order(format!(
			"FFmpeg didn't output access unit {}",
			ours.tag()
		)));
	}
	if let Some(theirs) = pending.theirs.front() {
		return Err(Failure::Order(format!("only FFmpeg output access unit {}", theirs.id)));
	}
	Ok(pending.compared)
}

/// The body of the `h265_decode_differential` fuzz target: where both decode a stream, their samples are the same.
///
/// A damaged stream has pictures that only one of them gives up on, so nothing else counts.
pub fn differential(data: &[u8]) {
	if let Err(failure @ Failure::Samples(_)) = compare(data) {
		panic!("{failure}");
	}
}
