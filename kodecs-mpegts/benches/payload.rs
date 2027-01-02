//! Isolate PSI checking and AVC assembly, neither of which dominates the MPEG-2 capture.
use kodecs_mpegts::{
	pes::{Carriage, Pes, Staging},
	psi::{PesStart, crc_ok},
	video::{Assembly, Codec, Unit},
};
use std::sync::Arc;
use swole::bench;

// The size of a single-program PAT, the maximum PMT, and a full private section.
#[bench(args = [16, 1024, 4096], setup = |n| vec![0x55; n], bytes = |n| n)]
fn crc(section: &[u8]) -> bool {
	crc_ok(section)
}

fn packet(len: usize) -> Vec<u8> {
	let mut data = vec![0x55; len + 9];
	data[..15].copy_from_slice(&[0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0, 0, 0, 0, 1, 0x65, 0x80]);
	data
}

fn picture(len: usize, staging: Arc<Staging>, pts: u64) -> Pes {
	let data = packet(len);
	let start = PesStart::parse(&data).unwrap();
	Pes::start(staging, &start, Some(pts), Carriage::Payload).unwrap()
}

// The write benchmark's ordinary picture and keyframe sizes, each in its own PES.
#[bench(args = [16_000, 100_000], setup = |len| picture(len, Arc::default(), 90_000), bytes = |len| len)]
fn assemble(pes: Pes) -> Unit {
	let len = pes.data().len();
	let mut assembly = Assembly::new(Codec::Avc);
	assembly.push(pes).unwrap();
	let unit = assembly.next(true).unwrap().unwrap();
	assert_eq!(unit.data.len(), len);
	unit
}

// A complete PES versus a PES grown one TS payload at a time, with and
// without an access unit delimiter and three continuation slices.
fn pictures(shape: &str) -> Vec<Pes> {
	let staging = Arc::<Staging>::default();
	let mut data = packet(16_000);
	if shape == "aud_four_slices" {
		data[13..21].copy_from_slice(&[0x09, 0xf0, 0, 0, 0, 1, 0x65, 0x80]);
		for at in [4009, 8009, 12009] {
			data[at..at + 6].copy_from_slice(&[0, 0, 0, 1, 0x61, 0x40]);
		}
	}
	let size = if shape == "whole" { data.len() } else { 184 };
	let start = PesStart::parse(&data[..size]).unwrap();
	(0..8)
		.map(|i| {
			let mut pes = Pes::start(staging.clone(), &start, Some(i * 1800), Carriage::Payload).unwrap();
			for chunk in data[size..].chunks(size) {
				pes.push(chunk).unwrap();
			}
			pes
		})
		.collect()
}

#[bench(args = ["whole", "ts", "aud_four_slices"], setup = pictures, bytes = 8 * 16_000)]
fn stream(pictures: Vec<Pes>) {
	let mut assembly = Assembly::new(Codec::Avc);
	let mut count = 0;
	for pes in pictures {
		assembly.push(pes).unwrap();
		while let Some(unit) = assembly.next(false).unwrap() {
			assert_eq!(swole::black_box(unit).data.len(), 16_000);
			count += 1;
		}
	}
	assert_eq!(count, 7);
	assert_eq!(assembly.next(true).unwrap().unwrap().data.len(), 16_000);
}

#[bench(setup = || (vec![0x55u8; 16_000], vec![0u8; 16_000]), bytes = 16_000)]
fn memcpy((src, dst): &mut (Vec<u8>, Vec<u8>)) {
	dst.copy_from_slice(src);
	swole::black_box(dst);
}

fn main() {
	swole::main();
}
