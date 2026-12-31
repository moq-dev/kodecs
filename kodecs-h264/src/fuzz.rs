//! The fuzz targets' bodies: `stream`, `split`, and `access_units`, which the tests also run over
//! the fixtures, `encode`, and `kernels`.

pub use crate::decode::{Memory, kernels};
use crate::{
	Decoder, Error, Nalu, NaluHeader, NaluType, Parser, Picture, Pps, SliceHeader, Sps, SpsMetadata, Unit, escape,
	split_annex_b, unescape,
};
#[cfg(feature = "encode")]
use crate::{
	Encoder, PlaneRef, Yuv420,
	encode::{Config, Profile, Rate},
};

/// The raw NAL budget: larger than any level's, so the levels bound what parses.
const MAX_BYTES: usize = 1 << 24;

/// Parses every NAL unit of an Annex B stream, checking that each SPS, PPS, and slice header
/// that parses writes back out to the same values.
pub fn stream(data: &[u8]) {
	let mut parser = Parser::new(MAX_BYTES);
	let mut stream = data;
	while !stream.is_empty() {
		let nal = match Nalu::next(&mut stream, parser.max_nal_bytes()) {
			Ok(Some(nal)) => nal,
			Ok(None) | Err(_) => break,
		};
		let mut raw = vec![nal.header.ref_idc << 5 | nal.header.type_.value()];
		raw.extend_from_slice(nal.payload);
		if nal.header.type_ == NaluType::Sps {
			let _ = SpsMetadata::parse(&raw, MAX_BYTES);
		}
		let parsed = parser.parse(&raw);
		if matches!(
			nal.header.type_,
			NaluType::Slice | NaluType::SliceIdr | NaluType::SliceDpa
		) {
			header(&mut parser, nal, &parsed);
		}
		match parsed {
			Ok(Unit::Sps { sps, raw: bytes }) => {
				assert_eq!(bytes, raw, "the unit borrows its bytes");
				assert_eq!(parser.sps(sps.id), Some(&sps), "the SPS is stored");
				self::sps(&sps)
			}
			Ok(Unit::Pps { pps, .. }) => {
				assert_eq!(parser.pps(pps.id), Some(&pps), "the PPS is stored");
				let sps = parser.sps(pps.sps_id).expect("the PPS's SPS");
				let mut check = Parser::new(MAX_BYTES);
				let mut out = Vec::new();
				sps.write(3, &mut out).expect("a parsed SPS writes");
				pps.write(nal.header.ref_idc, &mut out).expect("a parsed PPS writes");
				let mut written = &out[..];
				check.next(&mut written).expect("the SPS reads back");
				match check.next(&mut written) {
					Ok(Some(Unit::Pps { pps: read, .. })) => assert_eq!(read, pps, "the PPS round trips"),
					other => panic!("the written PPS reads back: {other:?}"),
				}
			}
			Ok(Unit::Slice {
				nal: parsed,
				header,
				sps,
				pps,
				..
			}) => {
				assert_eq!(parsed, nal.header, "the slice keeps its NAL header");
				slice(nal.header, header, &sps, &pps)
			}
			Ok(Unit::Unsupported { nal: parsed, .. } | Unit::Other { nal: parsed, .. }) => {
				assert_eq!(parsed, nal.header, "the unit keeps its NAL header");
			}
			Err(_) => {}
		}
	}
}

/// Checks that a slice `parser` read straight from its payload gives the header, or the error,
/// that unescaping the whole payload first does.
fn header(parser: &mut Parser, nal: Nalu, parsed: &Result<Unit, Error>) {
	let Ok(rbsp) = unescape(nal.payload, MAX_BYTES) else {
		return;
	};
	let expected = parser.parse_slice(&rbsp, nal.header).map(|(header, _, _)| header);
	match parsed {
		Ok(Unit::Slice { header, .. }) => assert_eq!(Ok(header), expected.as_ref(), "the slice header"),
		// The unit is over the level of the SPS it names, whatever its header.
		Err(Error::Budget) => {}
		other => assert_eq!(
			other.as_ref().err(),
			expected.as_ref().err(),
			"the slice header's error"
		),
	}
}

/// A picture as `split` compares it: its tag, size, and cropped planes, and the NAL unit by whose
/// end it was ready.
type Output = (usize, u64, usize, usize, [Vec<u8>; 3]);

/// Decodes an Annex B stream twice, each NAL unit whole and then pushed in pieces split at
/// random, checking that both give the same pictures, each ready by the end of the same unit,
/// and the same error for each unit. A hash of the stream seeds the splits, so every byte of it
/// is the stream's.
pub fn split(data: &[u8]) {
	let mut next = picker(data);
	let units = nal_units(data);

	let mut whole = Decoder::new();
	let mut pieces = Decoder::new();
	let (mut want, mut got) = (Vec::new(), Vec::new());
	for (index, unit) in units.iter().enumerate() {
		let tag = index as u64;
		let want_result = whole.unit(tag).finish_with(unit);
		drain(&mut whole, index, &mut want);

		let mut got_result = Ok(());
		let mut rest = *unit;
		let mut handle = pieces.unit(tag);
		while !rest.is_empty() {
			// Mostly small pieces, so most macroblocks and headers split.
			let size = 1 + if next(4) == 0 { next(rest.len()) } else { next(8) };
			let (piece, after) = rest.split_at(size.min(rest.len()));
			rest = after;
			got_result = got_result.and(handle.push(piece));
			while let Some(picture) = handle.next_picture() {
				got.push(output(index, picture));
			}
		}
		got_result = got_result.and(handle.finish());
		drain(&mut pieces, index, &mut got);
		assert_eq!(got_result, want_result, "unit {index} fails the same in pieces");
		assert_eq!(got, want, "unit {index} outputs the same pictures in pieces");
	}
	let want_result = whole.flush();
	drain(&mut whole, units.len(), &mut want);
	assert_eq!(pieces.flush(), want_result, "the flush fails the same");
	drain(&mut pieces, units.len(), &mut got);
	assert_eq!(got, want, "the flush outputs the same pictures");
}

/// Numbers below what each call is given, seeded by a hash of `data`.
fn picker(data: &[u8]) -> impl FnMut(usize) -> usize {
	let mut seed = data.iter().fold(0x9e37_79b9_7f4a_7c15u64, |s, &b| {
		(s ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
	}) | 1;
	move |n| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		(seed % n as u64) as usize
	}
}

fn nal_units(mut stream: &[u8]) -> Vec<&[u8]> {
	std::iter::from_fn(|| split_annex_b(&mut stream, MAX_BYTES).ok().flatten()).collect()
}

/// Decodes an Annex B stream an access unit at a time, checking that each yields at most one
/// picture, that none both comes out and is reported lost or is reported twice, and that where no
/// loss is reported, the same pictures come out as a NAL unit at a time. The stream is cut before
/// each picture's first unit, or now and then before another, or not there, as a hash of it says.
pub fn access_units(data: &[u8]) {
	let mut next = picker(data);
	let mut units: Vec<Vec<&[u8]>> = Vec::new();
	let mut sliced = true;
	for nal in nal_units(data).into_iter().filter(|nal| !nal.is_empty()) {
		let type_ = NaluType::new(nal[0]);
		let slice = matches!(type_, NaluType::Slice | NaluType::SliceIdr);
		// `first_mb_in_slice` is 0 when its first bit is set.
		let first = slice && nal.get(1).is_some_and(|byte| byte & 0x80 != 0);
		let leads = matches!(
			type_,
			NaluType::AuDelimiter | NaluType::Sps | NaluType::Pps | NaluType::Sei
		);
		let cut = sliced && (first || leads);
		if units.is_empty() || cut != (next(16) == 0) {
			units.push(Vec::new());
			sliced = false;
		}
		sliced |= slice;
		units.last_mut().expect("a unit").push(nal);
	}

	let mut decoder = Decoder::new();
	let mut lost = Vec::new();
	let mut clean = true;
	let mut got = Vec::new();
	for (index, nals) in units.iter().enumerate() {
		let tag = index as u64;
		let annex_b: Vec<u8> = nals.iter().flat_map(|nal| [&[0, 0, 1], *nal].concat()).collect();
		match decoder.decode_access_unit(&annex_b, tag) {
			Ok(unit) => {
				assert!(unit.picture || unit.lost.is_none(), "unit {index} lost no picture");
				lost.extend(unit.lost.map(|_| tag));
				lost.extend(unit.abandoned);
			}
			Err(_) => clean = false,
		}
		drain(&mut decoder, index, &mut got);
	}
	lost.extend(decoder.flush());
	drain(&mut decoder, units.len(), &mut got);

	let mut settled = lost.clone();
	settled.extend(got.iter().map(|(_, tag, ..)| tag));
	settled.sort_unstable();
	assert!(
		settled.is_sorted_by(|a, b| a < b),
		"each tag comes out or is lost, once: {lost:?}"
	);

	if clean && lost.is_empty() {
		let mut single = Decoder::new();
		let mut want = Vec::new();
		for (index, nals) in units.iter().enumerate() {
			for nal in nals {
				// Damage that costs no picture, such as an SEI message's, is an error here.
				let _ = single.unit(index as u64).finish_with(nal);
			}
			drain(&mut single, index, &mut want);
		}
		assert_eq!(single.flush(), None);
		drain(&mut single, units.len(), &mut want);
		assert!(got == want, "a NAL unit at a time outputs the same pictures");
	}
}

/// Takes every picture `decoder` holds ready, as of unit `index`.
fn drain(decoder: &mut Decoder, index: usize, out: &mut Vec<Output>) {
	while let Some(picture) = decoder.next_picture() {
		out.push(output(index, picture));
	}
}

fn output(index: usize, picture: &Picture) -> Output {
	let frame = picture.planes();
	let planes = [frame.y, frame.cb, frame.cr].map(|plane| {
		let rows = plane.data.len().div_ceil(plane.stride.max(1));
		(0..rows)
			.flat_map(|row| &plane.data[row * plane.stride..(row * plane.stride + plane.width).min(plane.data.len())])
			.copied()
			.collect()
	});
	(index, picture.tag(), picture.width(), picture.height(), planes)
}

/// Encodes up to four small pictures drawn from the input, on one thread and on several, checking
/// that both write the same bytes, that every header round trips, and that the stream decodes to
/// the encoder's reconstruction. The first bytes pick the profile, size, threads and rate, and
/// each picture's first bytes whether it is a key frame, how it samples the rest, and a new rate.
#[cfg(feature = "encode")]
pub fn encode(data: &[u8]) {
	let Some((&[setup, size, qp, bitrate], data)) = data.split_first_chunk() else {
		return;
	};
	// A QP, or a bitrate from starving a picture to letting it spend all it can.
	let rate = |kind: u8, qp: u8, bitrate: u8| {
		let bitrate = std::num::NonZeroU32::new(1000 << (bitrate % 12)).expect("a bitrate");
		match kind % 3 {
			0 => Rate::Quantizer(qp % 52),
			1 => Rate::Variable { bitrate },
			_ => Rate::Constant { bitrate },
		}
	};
	let (width, height) = (2 + usize::from(size & 15) * 4, 2 + usize::from(size >> 4) * 4);
	let mut config = Config::new(width as u32, height as u32, (30, 1));
	config.profile = [
		Profile::ConstrainedBaseline,
		Profile::Main,
		Profile::High,
		Profile::High,
	][usize::from(setup & 1 | setup >> 4 & 2)];
	config.rate = rate(setup >> 1, qp, bitrate);
	let mut one = Encoder::new(config).expect("a small picture encodes");
	config.threads = (2 + usize::from(setup >> 6)).try_into().expect("a thread");
	let mut many = Encoder::new(config).expect("a small picture encodes");

	let mut decoder = Decoder::new();
	let mut whole = Vec::new();
	for (n, picture) in data.chunks((data.len() / 4).max(5)).take(4).enumerate() {
		let Some((&[flags, scale, moved, spend], texels)) = picture.split_first_chunk() else {
			break;
		};
		if flags & 2 != 0 {
			let rate = rate(flags >> 2, spend, spend);
			let retuned = one.set_rate(rate);
			assert!(
				matches!(retuned, Ok(()) | Err(Error::Level)),
				"a valid rate fails only on its level: {retuned:?}"
			);
			assert_eq!(many.set_rate(rate), retuned, "the rate retunes the same on threads");
		}
		// Blocks of 1 to 8 samples a side, each a byte of the input, panned by `moved`.
		let shift = usize::from(scale & 3);
		let sample = |plane: usize, x: usize, y: usize| {
			let at = ((x + usize::from(moved & 15)) >> shift) + ((y + usize::from(moved >> 4)) >> shift) * 29;
			texels
				.get((at + plane * 7) % texels.len().max(1))
				.copied()
				.unwrap_or(128)
		};
		let planes: [Vec<u8>; 3] = std::array::from_fn(|i| {
			let (width, height) = if i == 0 {
				(width, height)
			} else {
				(width / 2, height / 2)
			};
			(0..width * height)
				.map(|at| sample(i, at % width, at / width))
				.collect()
		});
		let plane = |data, width, height| PlaneRef {
			data,
			stride: width,
			width,
			height,
		};
		let [y, cb, cr] = &planes;
		let frame = Yuv420 {
			y: plane(y, width, height),
			cb: plane(cb, width / 2, height / 2),
			cr: plane(cr, width / 2, height / 2),
		};
		let (mut out, mut threaded) = (Vec::new(), Vec::new());
		let key = flags & 1 != 0;
		let encoded = one.encode(frame, key, &mut out).expect("a picture encodes");
		let again = many
			.encode(frame, key, &mut threaded)
			.expect("a picture encodes on threads");
		assert_eq!(
			(encoded, &out),
			(again, &threaded),
			"picture {n} is the same on every number of threads"
		);
		assert_eq!(encoded.keyframe, key || n == 0, "picture {n} says whether it is a key");

		let unit = decoder
			.decode_access_unit(&out, n as u64)
			.expect("the encoder's stream decodes");
		assert_eq!((unit.lost, unit.abandoned), (None, None), "picture {n} decodes");
		let picture = decoder
			.next_picture()
			.expect("a picture without reordering is ready at once");
		let (_, _, _, _, got) = output(n, picture);
		let (_, _, _, _, want) = output(n, one.reconstruction());
		assert!(got == want, "picture {n} decodes to its reconstruction");
		whole.append(&mut out);
	}
	stream(&whole);
}

fn sps(sps: &Sps) {
	let mut out = Vec::new();
	sps.write(3, &mut out).expect("a parsed SPS writes");
	assert_eq!(
		Sps::parse(&out[4..], MAX_BYTES).as_ref(),
		Ok(sps),
		"the SPS round trips"
	);
}

fn slice(nal: NaluHeader, header: SliceHeader, sps: &Sps, pps: &Pps) {
	let mut out = Vec::new();
	let padding = header
		.write(nal, sps, pps, &mut out)
		.expect("a parsed slice header writes");
	let mut rbsp = unescape(&out[5..], MAX_BYTES).expect("the written header unescapes");
	let bits = 8 + rbsp.len() * 8 - usize::from(padding);
	// Stand-in slice data: a set bit where the padding starts, then the stop bit.
	let last = rbsp.len() - 1;
	match padding {
		0 => rbsp.push(0xc0),
		1 => {
			rbsp[last] |= 1;
			rbsp.push(0x80);
		}
		n => rbsp[last] |= 3 << (n - 2),
	}
	let mut written = vec![out[4]];
	escape(&rbsp, &mut written);

	let mut check = Parser::new(MAX_BYTES);
	let mut sets = Vec::new();
	sps.write(3, &mut sets).expect("a parsed SPS writes");
	pps.write(3, &mut sets).expect("a parsed PPS writes");
	let mut sets = &sets[..];
	check.next(&mut sets).expect("the SPS reads back");
	check.next(&mut sets).expect("the PPS reads back");
	match check.parse(&written) {
		Ok(Unit::Slice { header: reparsed, .. }) => {
			assert_eq!(reparsed.header_bit_size, bits, "the header ends where the writer says");
			// An unneeded override or weight flag in the input changes the size, not the values.
			let without_size = |mut h: SliceHeader| {
				h.header_bit_size = 0;
				h
			};
			assert_eq!(
				without_size(reparsed),
				without_size(header),
				"the slice header round trips"
			);
		}
		other => panic!("the written slice header reads back: {other:?}"),
	}
}

#[cfg(test)]
mod tests {
	/// Every fixture parses whole, and round trips.
	#[test]
	fn fixtures() {
		for name in super::super::tests::FIXTURES {
			let data = std::fs::read(format!(
				"{}/tests/data/{name}",
				std::env::var("CARGO_MANIFEST_DIR").unwrap()
			))
			.unwrap();
			super::stream(&data);
		}
	}

	/// Every fixture decodes the same pushed in pieces as whole, and an access unit at a time as a
	/// NAL unit at a time, under a few splits.
	#[test]
	fn fixtures_split() {
		for name in super::super::tests::FIXTURES {
			let data = std::fs::read(format!(
				"{}/tests/data/{name}",
				std::env::var("CARGO_MANIFEST_DIR").unwrap()
			))
			.unwrap();
			// Leading zero bytes change the hash, and so the splits, not the stream.
			for zeros in 0..4 {
				let mut input = vec![0; zeros];
				input.extend_from_slice(&data);
				super::split(&input);
				super::access_units(&input);
			}
		}
	}

	/// Random inputs of every length encode, on both profiles and at every kind of rate.
	#[cfg(feature = "encode")]
	#[test]
	fn random_encodes() {
		let mut seed = 0x9e37_79b9_7f4a_7c15u64;
		for n in 0..600 {
			let mut data: Vec<u8> = (0..4 + n * 2)
				.map(|_| {
					seed ^= seed << 13;
					seed ^= seed >> 7;
					seed ^= seed << 17;
					(seed >> 32) as u8
				})
				.collect();
			data[0] = data[0] & !7 | (n % 6) as u8;
			super::encode(&data);
		}
	}

	/// Each access unit is accounted for once however its bytes are damaged, or dropped.
	#[test]
	fn damaged_access_units() {
		let mut next = super::picker(&[]);
		for name in super::super::tests::FIXTURES {
			let data = std::fs::read(format!(
				"{}/tests/data/{name}",
				std::env::var("CARGO_MANIFEST_DIR").unwrap()
			))
			.unwrap();
			for _ in 0..60 {
				let mut damaged = data.clone();
				for _ in 0..1 + next(4) {
					let at = next(damaged.len());
					match next(3) {
						0 => damaged[at] ^= 1 << next(8),
						1 => drop(damaged.drain(at..(at + next(400)).min(damaged.len() - 1))),
						_ => damaged[at] = 0,
					}
				}
				super::access_units(&damaged);
			}
		}
	}

	/// Replays the inputs committed under `fuzz/regressions/stream/`, `split/` and `encode/`,
	/// so a crash the fuzzer found stays fixed on the stable toolchain.
	#[test]
	fn regressions() {
		replay("stream", super::stream);
		replay("split", super::split);
		replay("split", super::access_units);
		replay("access_units", super::access_units);
		#[cfg(feature = "encode")]
		replay("encode", super::encode);
	}

	fn replay(target: &str, run: fn(&[u8])) {
		let dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
			.join("fuzz/regressions")
			.join(target);
		// The published crate leaves out `fuzz/`. Skip only a missing directory, so an unreadable
		// one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			run(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
