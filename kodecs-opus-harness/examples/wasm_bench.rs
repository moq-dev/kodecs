//! The standalone WebAssembly size and speed probe `wasm-bench.sh` loads: [`prepare`] a stream,
//! then time each call that codes all of it.

use std::cell::RefCell;

use kodecs_opus_harness::stream::{SPECS, Spec};
use kodecs_opus_harness::{Decode, Encode, Implementation, MAX_FRAME};

const STREAMS: [&str; 5] = ["silk-wb", "hybrid-fb", "celt-fb-stereo", "celt-10ms", "silk-wb-stereo"];

struct Probe {
	spec: &'static Spec,
	encoder: Box<dyn Encode>,
	decoder: Box<dyn Decode>,
	pcm: Vec<f32>,
	pcm_i16: Vec<i16>,
	packets: Vec<Vec<u8>>,
	packet: Vec<u8>,
	out: Vec<f32>,
	out_i16: Vec<i16>,
}

thread_local! {
	static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

fn probe<T>(run: impl FnOnce(&mut Probe) -> T) -> T {
	PROBE.with_borrow_mut(|probe| run(probe.as_mut().expect("prepare a stream first")))
}

/// Set up stream `index`, returning the seconds of audio in it, or 0 past the last.
#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_prepare(index: usize) -> usize {
	let Some(name) = STREAMS.get(index) else {
		return 0;
	};
	let spec = SPECS.iter().find(|spec| spec.name == *name).unwrap();
	let implementation = Implementation::KodecsOpus;
	let pcm = spec.pcm();
	let stream = spec.encode_pcm(implementation, &pcm).unwrap();
	let samples = MAX_FRAME * usize::from(spec.encoder.channels);
	let probe = Probe {
		spec,
		encoder: implementation.encoder(&spec.encoder).unwrap(),
		decoder: implementation.decoder(&stream.decoder(0)).unwrap(),
		pcm_i16: pcm.iter().map(|&sample| (sample * 32768.0) as i16).collect(),
		pcm,
		packets: stream.packets,
		packet: vec![0; 1275 * 6],
		out: vec![0.0; samples],
		out_i16: vec![0; samples],
	};
	PROBE.set(Some(probe));
	spec.seconds
}

/// Where the stream's name starts in memory.
#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_name() -> *const u8 {
	probe(|probe| probe.spec.name.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_name_len() -> usize {
	probe(|probe| probe.spec.name.len())
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_encode() {
	probe(|probe| {
		probe.encoder.reset().unwrap();
		let frame = probe.spec.frame * usize::from(probe.spec.encoder.channels);
		for pcm in probe.pcm.chunks_exact(frame) {
			probe.encoder.encode(pcm, &mut probe.packet).unwrap();
		}
	});
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_encode_i16() {
	probe(|probe| {
		probe.encoder.reset().unwrap();
		let frame = probe.spec.frame * usize::from(probe.spec.encoder.channels);
		for pcm in probe.pcm_i16.chunks_exact(frame) {
			probe.encoder.encode_i16(pcm, &mut probe.packet).unwrap();
		}
	});
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_decode() {
	probe(|probe| {
		probe.decoder.reset().unwrap();
		for packet in &probe.packets {
			probe.decoder.decode(packet, &mut probe.out).unwrap();
		}
	});
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_bench_decode_i16() {
	probe(|probe| {
		probe.decoder.reset().unwrap();
		for packet in &probe.packets {
			probe.decoder.decode_i16(packet, &mut probe.out_i16).unwrap();
		}
	});
}

/// Run every call once, so the native build checks the probe.
fn main() {
	for index in 0..STREAMS.len() {
		assert_ne!(wasm_bench_prepare(index), 0);
		wasm_bench_encode();
		wasm_bench_encode_i16();
		wasm_bench_decode();
		wasm_bench_decode_i16();
	}
	assert_eq!(wasm_bench_prepare(STREAMS.len()), 0);
}

#[test]
fn every_call_runs() {
	main();
}
