//! Stream synthetic I420 frames through the encoder and decoder.
use kodecs_h264::{Decoder, Encoder, Error, Picture, PlaneRef, encode, split_annex_b};

fn i420(picture: &Picture) -> Vec<u8> {
	let mut pixels = Vec::new();
	for index in 0..3 {
		let plane = picture.plane(index);
		// The last row ends at width, without trailing padding.
		for row in plane.data.chunks(plane.stride) {
			pixels.extend_from_slice(&row[..plane.width]);
		}
	}
	pixels
}

fn main() -> Result<(), Error> {
	const WIDTH: usize = 32;
	const HEIGHT: usize = 24;
	let mut config = encode::Config::new(WIDTH as u32, HEIGHT as u32, (30, 1));
	config.video_signal = Some(encode::Signal::LIMITED_BT709);
	let mut encoder = Encoder::new(config)?;
	let mut decoder = Decoder::new();
	let mut out = Vec::new();
	let mut expected = Vec::new();
	let mut decoded = Vec::new();

	for frame in 0..3 {
		if frame == 1 {
			encoder.set_rate(encode::Rate::Quantizer(30))?;
		}
		let y: [u8; WIDTH * HEIGHT] = std::array::from_fn(|i| 16 + ((i + frame * 7) % 220) as u8);
		let cb = [96 + frame as u8; WIDTH * HEIGHT / 4];
		let cr = [160 - frame as u8; WIDTH * HEIGHT / 4];
		let input = [
			PlaneRef {
				data: &y,
				stride: WIDTH,
				width: WIDTH,
				height: HEIGHT,
			},
			PlaneRef {
				data: &cb,
				stride: WIDTH / 2,
				width: WIDTH / 2,
				height: HEIGHT / 2,
			},
			PlaneRef {
				data: &cr,
				stride: WIDTH / 2,
				width: WIDTH / 2,
				height: HEIGHT / 2,
			},
		];

		out.clear();
		encoder.encode(input, false, &mut out)?;
		// Encoding is lossy. The decoder must reproduce the encoder's reconstruction.
		expected.push(i420(encoder.reconstruction()));
		let mut stream = out.as_slice();
		while let Some(nal) = split_annex_b(&mut stream, out.len())? {
			let mut unit = decoder.unit(frame as u64);
			for piece in nal.chunks(32) {
				unit.push(piece)?;
				while let Some(picture) = unit.next_picture() {
					decoded.push(i420(picture));
				}
			}
			unit.finish()?;
			while let Some(picture) = decoder.next_picture() {
				decoded.push(i420(picture));
			}
		}
	}
	let result = decoder.flush();
	while let Some(picture) = decoder.next_picture() {
		decoded.push(i420(picture));
	}
	result?;
	assert_eq!(decoded, expected);
	println!("{} I420 pictures matched the encoder bit for bit", decoded.len());
	Ok(())
}

#[test]
fn roundtrip() -> Result<(), Error> {
	main()
}
