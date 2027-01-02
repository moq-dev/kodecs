use super::{Codec, Device, DeviceSelect, SMALL, Yuv, encode_cpu, ffmpeg_oracle, nv12};
use kodecs_vkvideo::Decoder;
use std::process::Command;

fn open(encode: &[Codec]) -> Device {
	let select = std::env::var_os("KODECS_VKVIDEO_DEVICE")
		.map_or(DeviceSelect::Auto, |path| DeviceSelect::RenderNode(path.into()));
	let device = Device::open_for(&select, encode, &[Codec::H264, Codec::H265]).expect("a Vulkan Video decoder");
	eprintln!("decoding on {}", device.name());
	device
}

/// Both software decoders expose cropped YUV planes and the tag on the original access unit.
fn software(codec: Codec, units: &[&[u8]]) -> Vec<(u64, Vec<u8>)> {
	let mut frames = Vec::new();
	macro_rules! decode {
		($decoder:expr, $flush:expr) => {{
			let mut decoder = $decoder;
			for i in 0..=units.len() {
				if let Some(unit) = units.get(i) {
					let result = decoder.decode_access_unit(unit, tag(i)).unwrap();
					assert!(result.picture && result.lost.is_none(), "{result:?}");
				} else {
					($flush)(&mut decoder);
				}
				while let Some(pic) = decoder.next_picture() {
					assert_eq!((pic.width(), pic.height()), SMALL);
					let planes = pic.planes();
					let copy = |data: &[u8], stride, width, height| {
						data.chunks(stride)
							.take(height)
							.flat_map(|row| &row[..width])
							.copied()
							.collect()
					};
					let (y, u, v) = (planes.y, planes.cb, planes.cr);
					let pixels = nv12(&Yuv {
						y: copy(y.data, y.stride, y.width, y.height),
						cb: copy(u.data, u.stride, u.width, u.height),
						cr: copy(v.data, v.stride, v.width, v.height),
					});
					frames.push((pic.tag(), pixels));
				}
			}
		}};
	}
	match codec {
		Codec::H264 => decode!(kodecs_h264::Decoder::new(), |d: &mut kodecs_h264::Decoder| assert_eq!(
			d.flush(),
			None
		)),
		Codec::H265 => decode!(kodecs_h265::Decoder::new(), kodecs_h265::Decoder::flush),
		_ => unreachable!(),
	}
	frames
}

fn tag(i: usize) -> u64 {
	u64::MAX - i as u64
}

fn compare(device: &Device, codec: Codec, units: &[&[u8]], reorder: bool) {
	let oracle = software(codec, units);
	let ffmpeg = ffmpeg_oracle(codec, units, SMALL);
	assert_eq!(oracle.len(), units.len());
	assert_eq!(oracle.iter().enumerate().any(|(i, (time, _))| *time != tag(i)), reorder);
	let mut decoder = Decoder::new(device, codec).unwrap();
	let mut decoded = Vec::new();
	for (i, unit) in units.iter().enumerate() {
		decoded.extend(
			decoder
				.decode(unit, tag(i))
				.unwrap_or_else(|e| panic!("{codec:?} input {i}: {e}")),
		);
	}
	let tail = decoder.flush();
	if reorder {
		assert!(!tail.is_empty(), "B stream delayed no output");
	}
	decoded.extend(tail);
	assert!(decoder.flush().is_empty());
	assert_eq!(decoded.len(), units.len());
	for (i, ((frame, (time, expected)), reference)) in decoded.iter().zip(oracle).zip(ffmpeg).enumerate() {
		assert_eq!((frame.width as usize, frame.height as usize), SMALL);
		assert_eq!(frame.timestamp, time, "{codec:?} display picture {i}");
		assert_eq!(frame.data.len(), SMALL.0 * SMALL.1 * 3 / 2);
		for (name, actual) in [("Vulkan", frame.data.as_ref()), ("FFmpeg", nv12(&reference).as_slice())] {
			assert_eq!(actual.len(), expected.len());
			if let Some(at) = actual.iter().zip(&expected).position(|(a, b)| a != b) {
				panic!(
					"{codec:?} {name} picture {i}, NV12 byte {at}: {} != {}",
					actual[at], expected[at]
				);
			}
		}
	}
}

#[test]
#[ignore = "requires Vulkan Video GPU and FFmpeg"]
fn hardware_round_trips_match_both_software_decoders() {
	let device = open(&[Codec::H264, Codec::H265]);
	for codec in [Codec::H264, Codec::H265] {
		let (_, frames) = encode_cpu(&device, codec, SMALL);
		let units: Vec<&[u8]> = frames.iter().map(|f| f.payload.as_ref()).collect();
		compare(&device, codec, &units, false);
		compare(&device, codec, &units[7..], false);
	}
}

/// A cropped stream with two closed GOPs, B pictures and AUD boundaries. Keep the
/// delimiters so the decoder also has to walk non-slice NALs.
fn reordered(codec: Codec, scaling: bool) -> Vec<u8> {
	let mut command = Command::new("ffmpeg");
	let source = format!("testsrc2=size={}x{}:rate=30", SMALL.0, SMALL.1);
	command.args([
		"-v",
		"error",
		"-f",
		"lavfi",
		"-i",
		&source,
		"-frames:v",
		"16",
		"-pix_fmt",
		"yuv420p",
		"-threads",
		"1",
	]);
	let gop = "aud=1:bframes=2:b-adapt=0:keyint=8:min-keyint=8:scenecut=0:open-gop=0:ref=3";
	if codec == Codec::H264 {
		let matrices = if scaling { ":cqm=jvt" } else { "" };
		command.args([
			"-c:v",
			"libx264",
			"-x264-params",
			&format!("{gop}:slices=2{matrices}"),
			"-f",
			"h264",
		]);
	} else {
		let matrices = if scaling {
			":scaling-list=default:temporal-layers=1"
		} else {
			""
		};
		command.args([
			"-c:v",
			"libx265",
			"-x265-params",
			&format!("{gop}:pools=none:frame-threads=1:log-level=error{matrices}"),
			"-f",
			"hevc",
		]);
	}
	let output = command.arg("-").output().unwrap();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	output.stdout
}

#[test]
#[ignore = "requires Vulkan Video GPU and FFmpeg with libx264 and libx265"]
fn cropped_b_pictures_and_idr_cuts_are_bit_exact() {
	let device = open(&[]);
	for (codec, scaling) in [Codec::H264, Codec::H265]
		.into_iter()
		.flat_map(|c| [(c, false), (c, true)])
	{
		assert!(!device.encodes(codec));
		let data = reordered(codec, scaling);
		let mut starts: Vec<_> = data
			.windows(4)
			.enumerate()
			.filter_map(|(i, bytes)| {
				let delimiter = if codec == Codec::H264 {
					bytes[3] & 31 == 9
				} else {
					bytes[3] >> 1 == 35
				};
				(bytes[..3] == [0, 0, 1] && delimiter).then_some(i)
			})
			.collect();
		assert_eq!(starts.len(), 16);
		starts.push(data.len());
		let units: Vec<_> = starts.windows(2).map(|p| &data[p[0]..p[1]]).collect();
		let mut first = units[0];
		let scaled = match codec {
			Codec::H264 => {
				let mut parser = kodecs_h264::Parser::new(first.len());
				loop {
					if let kodecs_h264::Unit::Slice { sps, pps, .. } = parser.next(&mut first).unwrap().unwrap() {
						break sps.scaling.is_some() || pps.scaling.is_some();
					}
				}
			}
			Codec::H265 => {
				let mut parser = kodecs_h265::Parser::new(first.len());
				loop {
					if let kodecs_h265::Unit::Slice { sps, .. } = parser.next(&mut first).unwrap().unwrap() {
						break sps.scaling_list_enabled;
					}
				}
			}
			_ => unreachable!(),
		};
		assert_eq!(scaled, scaling, "{codec:?} scaling lists");
		compare(&device, codec, &units, true);
		compare(&device, codec, &units[8..], true);
	}
}
