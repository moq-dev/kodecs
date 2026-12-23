//! The H.264 decoder against the ITU-T H.264.1 conformance streams on real hardware, bit for bit.

use kodecs_h264_harness::conformance::{self, Archive};
use kodecs_h264_harness::{Error, Picture, Plane, Result};

use super::{Config, Decoder, Frame};
use crate::testing;

/// A stream that fails, and why.
struct Failure {
	/// Part of the `vaQueryVendorString` of the driver it fails on, or `None` for every driver.
	driver: Option<&'static str>,
	stream: &'static str,
	reason: &'static str,
}

const FAILS: &[Failure] = &[Failure {
	driver: None,
	stream: "CVFC1_Sony_C",
	reason: "crops the left and top edges, which the decoder refuses",
}];

/// The decoder behind the harness's trait, holding the pictures it has output.
struct Vaapi {
	decoder: Decoder,
	/// The pictures output and not yet received, in output order.
	ready: std::collections::VecDeque<Frame>,
	/// The chroma of the picture last received, which the harness wants as two planes.
	chroma: [Vec<u8>; 2],
	/// The picture last received, which the harness borrows.
	current: Option<Frame>,
}

impl Vaapi {
	fn new() -> Self {
		let mut config = Config::new();
		config.device = Some(testing::device());
		Self {
			decoder: Decoder::new(config).expect("open a VA-API H.264 decoder"),
			ready: Default::default(),
			chroma: Default::default(),
			current: None,
		}
	}
}

impl kodecs_h264_harness::Decoder for Vaapi {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		self.ready.extend(
			self.decoder
				.decode(au, id)
				.map_err(|err| Error::Decoder(Box::new(err)))?,
		);
		Ok(())
	}

	fn flush(&mut self) -> Result<()> {
		self.ready
			.extend(self.decoder.flush().map_err(|err| Error::Decoder(err.into()))?);
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		let Some(frame) = self.ready.pop_front() else {
			return Ok(None);
		};
		let frame = &*self.current.insert(frame);
		let (width, height) = (frame.width as usize, frame.height as usize);
		let (luma, chroma) = frame.data.split_at(width * height);
		for (index, plane) in self.chroma.iter_mut().enumerate() {
			plane.clear();
			plane.extend(chroma.iter().skip(index).step_by(2));
		}
		let plane = |data, stride| Plane { data, stride };
		Ok(Some(Picture {
			id: frame.timestamp,
			width,
			height,
			planes: [
				plane(luma, width),
				plane(&self.chroma[0], width / 2),
				plane(&self.chroma[1], width / 2),
			],
		}))
	}
}

/// Every in-scope stream decodes to its reference output but those [`FAILS`] lists for this
/// driver, and each of those still fails, so the list stays exact.
#[test]
#[ignore = "requires a VA-API render node and `just fetch`"]
fn conformance_streams_match_their_reference() {
	let driver = testing::display()
		.query_vendor_string()
		.expect("the driver names itself");
	let mut unexpected = Vec::new();
	for stream in conformance::streams() {
		let archive = Archive::open(stream).unwrap_or_else(|err| panic!("{}: {err}", stream.name));
		let known = FAILS
			.iter()
			.find(|failure| failure.stream == stream.name && failure.driver.is_none_or(|name| driver.contains(name)));
		match (archive.check(&mut Vaapi::new()), known) {
			(Ok(_), None) | (Err(_), Some(_)) => {}
			(Ok(_), Some(failure)) => unexpected.push(format!(
				"{} passes, but is listed as failing: {}",
				stream.name, failure.reason
			)),
			(Err(err), None) => unexpected.push(format!("{} fails: {err}", stream.name)),
		}
	}
	assert!(
		unexpected.is_empty(),
		"on {driver}, {} streams:\n{}",
		unexpected.len(),
		unexpected.join("\n")
	);
}
