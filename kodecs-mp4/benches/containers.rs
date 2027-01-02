//! Run with `swole bench -p kodecs-mp4`. Fragment rates count all wire bytes,
//! including borrowed media. Indexing counts only the ranges the reader requests.
use kodecs_mp4::{
	FourCC,
	fmp4::{Brands, Demux, Event, InitTrack, Input, Limits, Mux, Run, RunFlags, TrackKind},
	mp4::{Index, Indexer, Operation, Writer},
};
use std::num::NonZeroU32;
use swole::{WithThroughput, bench, black_box, with_bytes};

const LIMITS: Limits = Limits {
	metadata: 1 << 20,
	samples: 4096,
	media: 1 << 24,
};
const SAMPLES: usize = 64;

fn run() -> Run<'static> {
	Run::new(1, 1, 0, RunFlags::Inherited)
}

fn samples(count: usize) -> Vec<Input<'static>> {
	(0..count)
		.map(|i| Input::new(&[0x55; 512][..256 + i % 257], 1024, 0))
		.collect()
}

fn fragment(rows: &[Input<'_>]) -> Vec<u8> {
	let mut out = Vec::new();
	let next = Mux::new(LIMITS)
		.fragment(run(), rows, |part| out.extend_from_slice(part))
		.unwrap();
	assert_eq!(next, rows.len() as u64 * 1024);
	out
}

fn inputs(count: usize) -> WithThroughput<Vec<Input<'static>>> {
	let rows = samples(count);
	let bytes = fragment(&rows).len();
	with_bytes(rows, bytes)
}

#[bench(args = [1, SAMPLES], setup = inputs)]
fn mux(rows: &[Input<'static>]) -> u64 {
	Mux::new(LIMITS)
		.fragment(run(), rows, |part| {
			black_box(part);
		})
		.unwrap()
}

fn wire() -> WithThroughput<Vec<u8>> {
	let bytes = fragment(&samples(SAMPLES));
	let len = bytes.len();
	with_bytes(bytes, len)
}

#[bench(setup = wire)]
fn read(bytes: &[u8]) {
	let mut reader = Demux::standalone(LIMITS);
	let mut samples = 0;
	reader
		.push(bytes, |event| {
			if let Event::End = black_box(event) {
				samples += 1;
			}
		})
		.unwrap();
	reader.finish().unwrap();
	assert_eq!(samples, SAMPLES);
}

// Finalize an audio recording so the indexer actually walks stts, stsz and stco.
fn recording() -> WithThroughput<Vec<u8>> {
	let mut entry = [0; 28];
	entry[7] = 1;
	let track = InitTrack {
		id: NonZeroU32::MIN,
		timescale: NonZeroU32::new(48000).unwrap(),
		kind: TrackKind::Audio,
		entry_kind: FourCC::new(*b"mp4a"),
		entry_body: &entry,
		duration: 1024,
		size: 0,
		flags: 0,
		media_start: None,
	};
	let brands = Brands {
		major: FourCC::new(*b"isom"),
		minor: 0,
		compatible: &[],
	};
	let mut init = Vec::new();
	Mux::init(brands, &[track], |part| init.extend_from_slice(part)).unwrap();
	let (mut writer, mut file) = Writer::new(&init, LIMITS, None).unwrap();
	let media = fragment(&samples(1024));
	file.extend(writer.fragment(&media, &[]).unwrap());
	file.extend(media);
	for operation in writer.finish(&[]).unwrap().operations() {
		match operation {
			Operation::Truncate(len) => file.truncate(len as usize),
			Operation::Write(at, data) => {
				let start = at as usize;
				let end = start + data.len();
				file.resize(file.len().max(end), 0);
				file[start..end].copy_from_slice(data);
			}
			Operation::Sync => {}
			_ => unreachable!(),
		}
	}
	let mut reader = Indexer::new(file.len() as u64);
	let mut bytes = 0;
	while let Some(range) = reader.next_range() {
		let part = &file[range.start as usize..range.end as usize];
		reader.push(part).unwrap();
		bytes += part.len();
	}
	assert_eq!(reader.finish().unwrap().tracks[0].samples.len(), 1024);
	with_bytes(file, bytes)
}

#[bench(setup = recording)]
fn index(file: &[u8]) -> Index {
	Index::parse(file).unwrap()
}

fn buffers() -> WithThroughput<(Vec<u8>, Vec<u8>)> {
	let src = fragment(&samples(SAMPLES));
	let n = src.len();
	with_bytes((src, vec![0; n]), n)
}

#[bench(setup = buffers)]
fn memcpy((src, dst): &mut (Vec<u8>, Vec<u8>)) {
	dst.copy_from_slice(src);
	black_box(dst);
}

fn main() {
	swole::main();
}
