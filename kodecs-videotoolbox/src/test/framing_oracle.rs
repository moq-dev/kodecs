//! The old Rust classifier, picture check and sample writer, independent
//! of the generated framing code and of its parameter-set collection.
use super::oracle::draw;
use super::*;
use bytes::Bytes;
use kodecs_h264::NaluType;

enum Kind {
	Set,
	Picture {
		keyframe: bool,
		rasl: bool,
		cra: bool,
		bla: bool,
	},
	Sei,
	/// An access unit delimiter, which only comes first.
	Delimiter,
	/// An HEVC end of sequence or bitstream, after which a CRA starts afresh.
	End,
	Other,
	Skip,
}

fn kind(codec: Codec, raw: &[u8]) -> Result<Kind, Error> {
	let bad = Error::Bitstream("invalid NAL header or missing payload");
	let k = match codec {
		Codec::H264 => {
			let n = kodecs_h264::Nalu::new(raw, raw.len()).map_err(|_| bad)?;
			match n.header.type_ {
				NaluType::Sps => Kind::Set,
				NaluType::Pps => Kind::Set,
				NaluType::SliceIdr => Kind::Picture {
					keyframe: true,
					rasl: false,
					cra: false,
					bla: false,
				},
				NaluType::Slice => Kind::Picture {
					keyframe: false,
					rasl: false,
					cra: false,
					bla: false,
				},
				NaluType::Sei => Kind::Sei,
				NaluType::AuDelimiter => Kind::Delimiter,
				NaluType::SeqEnd | NaluType::StreamEnd | NaluType::FillerData => Kind::Other,
				NaluType::SliceDpa | NaluType::SliceDpb | NaluType::SliceDpc => {
					return Err(Error::Bitstream("unsupported AVC slice partition"));
				}
				_ => Kind::Skip,
			}
		}
		Codec::H265 => {
			let n = kodecs_h265::Nalu::new(raw, raw.len()).map_err(|_| bad)?;
			if n.layer() != 0 {
				return Ok(Kind::Skip);
			}
			match n.kind() {
				32 => Kind::Set,
				33 => Kind::Set,
				34 => Kind::Set,
				36 | 37 => Kind::End,
				39 | 40 => Kind::Sei,
				35 => Kind::Delimiter,
				38 => Kind::Other,
				8 | 9 => Kind::Picture {
					keyframe: false,
					rasl: true,
					cra: false,
					bla: false,
				},
				41..=63 => Kind::Skip,
				_ if n.is_slice() => Kind::Picture {
					keyframe: n.is_irap(),
					rasl: false,
					cra: n.kind() == 21,
					bla: (16..=18).contains(&n.kind()),
				},
				_ => Kind::Skip,
			}
		}
	};
	let header = match codec {
		Codec::H264 => 1,
		Codec::H265 => 2,
	};
	if !matches!(k, Kind::Sei | Kind::Delimiter | Kind::End | Kind::Other | Kind::Skip) && raw.len() <= header {
		return Err(Error::Bitstream("missing NAL payload"));
	}
	Ok(k)
}

/// Read a PPS's ID, which needs no SPS.
fn pps_id(codec: Codec, nal: &[u8]) -> Result<u8, Error> {
	const BAD: Error = Error::Bitstream("invalid PPS ID");
	match codec {
		Codec::H264 => {
			let nalu = kodecs_h264::Nalu::new(nal, nal.len()).map_err(|_| BAD)?;
			let rbsp = kodecs_h264::unescape(nalu.payload, nal.len()).map_err(|_| BAD)?;
			let (id, _) = kodecs_h264::Pps::ids(&rbsp).map_err(|_| BAD)?;
			Ok(id)
		}
		Codec::H265 => {
			let nalu = kodecs_h265::Nalu::new(nal, nal.len()).map_err(|_| BAD)?;
			kodecs_h265::Pps::peek_id(&nalu).map_err(|_| BAD)
		}
	}
}

fn record_picture(
	codec: Codec,
	picture: &mut Option<(bool, bool, bool, bool)>,
	keyframe: bool,
	rasl: bool,
	cra: bool,
	bla: bool,
) -> Result<(), Error> {
	let current = (keyframe, rasl, cra, bla);
	if let Some(old) = picture {
		// The second field of an AVC IDR picture may be a P field (7.4.1.2.4).
		if codec == Codec::H264 && old.0 && !keyframe {
			return Ok(());
		}
		if old.0 != keyframe {
			return Err(Error::Bitstream("mixed random access and delta slices"));
		}
		if *old != current {
			return Err(Error::Bitstream("mixed picture types"));
		}
	}
	*picture = Some(current);
	Ok(())
}

fn encode(codec: Codec, headers: &[&[u8]], mut bytes: &[u8], length_size: usize) -> Result<(Bytes, bool), Error> {
	if !matches!(length_size, 1 | 2 | 4) {
		return Err(Error::Bitstream("invalid NAL length size"));
	}
	let mut picture = None;
	let mut data = Vec::with_capacity(bytes.len());
	// Parameter sets follow a delimiter (H.264 7.4.1.2.3, H.265 7.4.2.4.4).
	let mut headers_at = 0;
	while !bytes.is_empty() {
		let (prefix, rest) = bytes
			.split_at_checked(length_size)
			.ok_or(Error::Bitstream("truncated NAL length"))?;
		let len = prefix.iter().fold(0usize, |n, &b| (n << 8) | usize::from(b));
		let (nal, rest) = rest.split_at_checked(len).ok_or(Error::Bitstream("truncated NAL"))?;
		let kind = kind(codec, nal)?;
		match kind {
			Kind::Picture {
				keyframe,
				rasl,
				cra,
				bla,
			} => record_picture(codec, &mut picture, keyframe, rasl, cra, bla)?,
			Kind::Set => return Err(Error::Bitstream("expected out-of-band parameter sets")),
			Kind::Sei | Kind::Delimiter | Kind::End | Kind::Other | Kind::Skip => {}
		}
		if matches!(kind, Kind::Skip) {
			bytes = rest;
			continue;
		}
		let leading = data.len() == headers_at;
		data.extend_from_slice(&[0, 0, 0, 1]);
		data.extend_from_slice(nal);
		if leading && matches!(kind, Kind::Delimiter) {
			headers_at = data.len();
		}
		bytes = rest;
	}
	let keyframe = picture.ok_or(Error::Bitstream("no picture in sample"))?.0;
	if keyframe {
		data.splice(headers_at..headers_at, crate::fuzz::annex_b(headers));
	}
	Ok((data.into(), keyframe))
}

#[test]
fn pps_refusals() {
	let mut seed = 65;
	for (codec, header) in [(Codec::H264, &[0x68][..]), (Codec::H265, &[68, 1][..])] {
		for i in 0..if cfg!(miri) { 12 } else { 2048 } {
			let mut nal = header.to_vec();
			nal.extend((0..(i % 8)).map(|_| draw(&mut seed) as u8));
			let valid = nal.len() > header.len() && pps_id(codec, &nal).is_ok();
			assert_eq!(
				ParameterSets::from_nals(codec, [nal.as_slice()]).is_ok(),
				valid,
				"{nal:?}"
			);
			assert_eq!(
				AccessUnit::parse(codec, &crate::fuzz::annex_b(&[&nal])).is_ok(),
				valid,
				"{nal:?}"
			);
		}
	}
}

#[test]
fn sample_and_annex_b() {
	let mut seed = 42;
	for codec in [Codec::H264, Codec::H265] {
		let headers: &[&[u8]] = match codec {
			Codec::H264 => &[AVC_SPS, &[0x68, 0xe0], &[6, 0x80]],
			Codec::H265 => &[&[64, 1, 1], HEVC_SPS, &[68, 1, 0xc0], &[78, 1, 0x80]],
		};
		let sets = ParameterSets::from_nals(codec, headers.iter().copied()).unwrap();
		for i in 0..if cfg!(miri) { 16 } else { 4096 } {
			let width = [1, 2, 4][i % 3];
			let mut bytes = Vec::new();
			for _ in 0..=draw(&mut seed) % 5 {
				let nal = match codec {
					Codec::H264 => vec![(draw(&mut seed) % 32) as u8 | 0x40, 0x81],
					Codec::H265 => vec![((draw(&mut seed) % 64) * 2) as u8, 1, 0x81],
				};
				bytes.extend_from_slice(&(nal.len() as u32).to_be_bytes()[4 - width..]);
				bytes.extend(nal);
			}
			if i % 4 == 0 {
				bytes.truncate(draw(&mut seed) % bytes.len());
			}
			let expected = encode(codec, headers, &bytes, width);
			let actual = crate::framing::annex_b(&sets, &bytes, width);
			assert_eq!(actual, expected, "{codec:?} {bytes:?}");
			if let Ok((payload, keyframe)) = expected {
				let unit = AccessUnit::parse(codec, &payload).unwrap();
				assert_eq!((unit.has_picture, unit.keyframe), (true, keyframe));
				let mut rest = &payload[..];
				let mut sample = Vec::new();
				while let Some(raw) = kodecs_h264::split_annex_b(&mut rest, payload.len()).unwrap() {
					let nal = if codec == Codec::H265 {
						kodecs_h265::Nalu::new(raw, raw.len()).unwrap().data()
					} else {
						raw
					};
					if !matches!(kind(codec, nal).unwrap(), Kind::Set | Kind::Skip) {
						sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
						sample.extend_from_slice(nal);
					}
				}
				assert_eq!(unit.sample, sample);
				if keyframe {
					assert_eq!(unit.parameters.ordered().unwrap(), &headers[..headers.len() - 1]);
				} else {
					assert_eq!(unit.parameters, ParameterSets::new(codec));
				}
			}
		}
	}
}

// Pre-port SPS admission, including the distinct AVC and HEVC VUI recovery policies.
fn sequence(codec: Codec, raw: &[u8]) -> Result<(usize, Range), Error> {
	let (depth, full) = match codec {
		Codec::H264 => {
			match kodecs_h264::Sps::parse(raw, raw.len()) {
				Ok(sps) => {
					// Check only what NV12 output needs. The session refuses
					// any interlacing, profile or level it cannot decode.
					if sps.chroma_format_idc != 1 || sps.bit_depth_luma != 8 || sps.bit_depth_chroma != 8 {
						return Err(Error::Bitstream("expected 8-bit AVC 4:2:0"));
					}
					let limits =
						kodecs_h264::dpb::Limits::new(&sps).map_err(|_| Error::Bitstream("invalid AVC DPB"))?;
					(
						limits.reorder(),
						sps.vui.and_then(|v| v.video_signal).is_some_and(|v| v.full_range),
					)
				}
				Err(_) => {
					// SpsMetadata deliberately retains the catalog prefix when the
					// VUI or trailing syntax is damaged. A malformed VUI cannot
					// safely provide a reorder or range declaration, so use the
					// bounded AVC maximum and the video-range default.
					let metadata = kodecs_h264::SpsMetadata::parse(raw, raw.len())
						.map_err(|_| Error::Bitstream("invalid AVC SPS"))?;
					if metadata.vui.is_ok() {
						return Err(Error::Bitstream("invalid AVC SPS"));
					}
					if metadata.chroma_format_idc != 1 || metadata.bit_depth_luma != 8 || metadata.bit_depth_chroma != 8
					{
						return Err(Error::Bitstream("expected 8-bit AVC 4:2:0"));
					}
					(16, false)
				}
			}
		}
		Codec::H265 => {
			let nalu = kodecs_h265::Nalu::new(raw, raw.len()).map_err(|_| Error::Bitstream("invalid HEVC SPS"))?;
			match kodecs_h265::Sps::parse(&nalu) {
				Ok(sps) => {
					if sps.chroma_format_idc != 1 || sps.bit_depth_luma_minus8 != 0 || sps.bit_depth_chroma_minus8 != 0
					{
						return Err(Error::Bitstream("expected 8-bit HEVC 4:2:0"));
					}
					let depth = sps.max_num_reorder_pics[usize::from(sps.max_sub_layers_minus1)];
					// H.265 A.4.2 caps the DPB at 16 pictures.
					if depth >= 16 {
						return Err(Error::Bitstream("invalid HEVC reorder depth"));
					}
					(
						usize::from(depth),
						sps.vui
							.and_then(|v| v.video_signal)
							.is_some_and(|v| v.video_full_range_flag),
					)
				}
				Err(_) => {
					let metadata =
						kodecs_h265::SpsMetadata::parse(&nalu).map_err(|_| Error::Bitstream("invalid HEVC SPS"))?;
					if metadata.chroma_format_idc != 1
						|| metadata.bit_depth_luma_minus8 != 0
						|| metadata.bit_depth_chroma_minus8 != 0
					{
						return Err(Error::Bitstream("expected 8-bit HEVC 4:2:0"));
					}
					let depth = metadata.max_num_reorder_pics[usize::from(metadata.max_sub_layers_minus1)];
					if depth >= 16 {
						return Err(Error::Bitstream("invalid HEVC reorder depth"));
					}
					let full = metadata
						.vui
						.as_ref()
						.ok()
						.and_then(Option::as_ref)
						.is_some_and(|v| v.video_signal.is_some_and(|s| s.video_full_range_flag));
					(usize::from(depth), full)
				}
			}
		}
	};
	Ok((depth, if full { Range::Full } else { Range::Video }))
}

#[test]
fn sequence_refusals() {
	for (codec, raw, header) in [(Codec::H264, AVC_SPS, 1), (Codec::H265, HEVC_SPS, 2)] {
		// Keep the NAL type fixed. Flip each payload bit in turn and truncate at every byte.
		for i in (header..raw.len()).step_by(if cfg!(miri) { 17 } else { 1 }) {
			let check = |nal: &[u8]| {
				let actual = ParameterSets::from_nals(codec, [nal]).unwrap().sequence();
				assert_eq!(actual, sequence(codec, nal), "{codec:?} {nal:?}");
			};
			if i > header {
				check(&raw[..i]);
			}
			for bit in 0..if cfg!(miri) { 1 } else { 8 } {
				let mut nal = raw.to_vec();
				nal[i] ^= 1 << bit;
				check(&nal);
			}
		}
	}
}
