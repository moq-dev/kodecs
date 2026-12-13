//! A stream that breaks its own `max_num_reorder_frames` is an error, not output out of order.

use kodecs_h264::{Decoder, Error};

/// A 64x64 Main stream whose VUI declares `max_num_reorder_frames` 0 and `max_dec_frame_buffering`
/// 1, with `pic_order_cnt_lsb` 0 (IDR), 130, 4, 6, 8: POC 130 precedes three pictures it follows in
/// output order (moq-dev/kodecs#151).
const STREAM: &str = "\
00000001674d002888894213602d41804190000003001000000303c0da08\
846a0000000168ee3c800000000165b8008001fffec5f26ffc0a56b8d892\
591994f1a3347cead56ce912f5498694fd90b7196b60367f5bf4e048b08e\
080351e285fd48e151e0ce3543100a8a8da5ae8fc7080000000121e00420\
87ffa92f80d1c85d0f4dba524339e599ee93f90ae00000000121e0080107\
ffa92f80f95938bb77c00000000121e00c0187ffa92f80d1c85d0f4dba52\
4339e599ee93f90ae00000000121e0100207ffa92f80f95938bb77c0";

fn stream() -> Vec<u8> {
	(0..STREAM.len())
		.step_by(2)
		.map(|i| u8::from_str_radix(&STREAM[i..i + 2], 16).unwrap())
		.collect()
}

/// The NAL units of an Annex B stream with four-byte start codes, without them.
fn nals(data: &[u8]) -> Vec<&[u8]> {
	let mut starts: Vec<usize> = (0..data.len().saturating_sub(3))
		.filter(|&i| data[i..i + 4] == [0, 0, 0, 1])
		.collect();
	starts.push(data.len());
	starts.windows(2).map(|w| &data[w[0] + 4..w[1]]).collect()
}

/// The pictures out before the error, and the error.
fn decode(data: &[u8]) -> (usize, Result<(), Error>) {
	let mut decoder = Decoder::new();
	let mut pictures = 0;
	for (tag, nal) in nals(data).into_iter().enumerate() {
		let result = decoder.unit(tag as u64).finish_with(nal);
		while decoder.next_picture().is_some() {
			pictures += 1;
		}
		if result.is_err() {
			return (pictures, result);
		}
	}
	let result = decoder.flush();
	while decoder.next_picture().is_some() {
		pictures += 1;
	}
	(pictures, result)
}

/// With one frame of buffer, picture 4 follows 130 out of order, so decoding fails once 0 and 130
/// are out rather than outputting 4 after 130.
#[test]
fn reorder_limit_broken() {
	assert_eq!(decode(&stream()), (2, Err(Error::Order)));
}

/// A stream that continues past the error finds its numbering unbroken: each later picture that
/// follows the 130 output is refused for its order too, not for a missing reference.
#[test]
fn continues_after_order_error() {
	let data = stream();
	let mut decoder = Decoder::new();
	let mut errors = Vec::new();
	for (tag, nal) in nals(&data).into_iter().enumerate() {
		if let Err(err) = decoder.unit(tag as u64).finish_with(nal) {
			errors.push(err);
		}
	}
	if let Err(err) = decoder.flush() {
		errors.push(err);
	}
	assert!(
		!errors.is_empty() && errors.iter().all(|&e| e == Error::Order),
		"{errors:?}"
	);
	let mut pictures = 0;
	while decoder.next_picture().is_some() {
		pictures += 1;
	}
	assert_eq!(pictures, 2);
}
