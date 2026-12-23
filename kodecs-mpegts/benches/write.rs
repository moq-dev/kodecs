//! What laying a stream onto its PCR grid costs a packet: placing it against the receiver's
//! buffers and repeating the tables around it.
//!
//! Run with `cargo bench -p kodecs-mpegts --bench write`.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use kodecs_mpegts::Pid;
use kodecs_mpegts::schedule::{Buffer, Psi, Schedule, Si, Tables, Timing, Unit, ahead, slot};
use kodecs_mpegts::write::{NULL_PACKET, PesUnit, adaptation_packet, pes_packets, section_packets};
use swole::bench;

const PMT: u16 = 0x1000;
const VIDEO: u16 = 0x100;
const AUDIO: [u16; 2] = [0x110, 0x111];
const SDT: u16 = 0x11;
/// How far ahead of its decode time a picture goes out at most.
const WINDOW: Duration = Duration::from_millis(500);

/// Whether nulls pad the output to a constant rate, which times every packet against the T-STD.
#[derive(Clone, Copy)]
enum Output {
	Padded,
	Unpadded,
}

impl fmt::Display for Output {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.write_str(match self {
			Self::Padded => "padded",
			Self::Unpadded => "unpadded",
		})
	}
}

struct Program {
	rate: Option<u64>,
	buffers: Vec<(Pid, Buffer)>,
	/// In the order they are released, with the first slot each may go out in and whether it is a
	/// keyframe.
	units: Vec<(u128, bool, Unit)>,
}

/// Two seconds of 50 pictures a second at 8 Mb/s, a keyframe each half second, and two AAC streams.
fn program(output: Output) -> Program {
	let pid = |value| Pid::new(value).expect("13 bits");
	let origin = Schedule::<()>::new(WINDOW).origin();
	let video = Buffer::new(24_000_000)
		.with_leak(20_000_000)
		.with_decoder(1_250_000, WINDOW);
	let audio = Buffer::new(2_000_000).with_decoder(3_584, Duration::from_millis(60));
	let mut units = Vec::new();
	let mut push = |on: u16, buffer: &Buffer, at: Duration, bytes: usize, keyframe: bool| {
		let mut unit = match on {
			VIDEO => PesUnit::video(pid(on), 0),
			_ => PesUnit::audio(pid(on), 0),
		};
		unit.keyframe = keyframe;
		let mut packets = Vec::new();
		pes_packets(&mut packets, &unit, &vec![0; bytes], false).expect("one PES holds a unit");
		let decode = origin + at;
		let by = decode - buffer.drain();
		let release = slot(by) - ahead(Some(buffer), slot(WINDOW));
		let unit = Unit::new(pid(on), Timing { by, decode }, packets).with_keyframe(keyframe);
		units.push((release, by, keyframe, unit));
	};
	for picture in 0..100 {
		let keyframe = picture % 25 == 0;
		let bytes = if keyframe { 100_000 } else { 16_000 };
		push(VIDEO, &video, Duration::from_millis(20) * picture, bytes, keyframe);
	}
	for on in AUDIO {
		for frame in 0..94 {
			push(on, &audio, Duration::from_nanos(21_333_333) * frame, 512, false);
		}
	}
	units.sort_by_key(|&(release, by, ..)| (release, by));
	Program {
		rate: match output {
			Output::Padded => Some(12_000_000),
			Output::Unpadded => None,
		},
		buffers: [(VIDEO, video), (AUDIO[0], audio), (AUDIO[1], audio)]
			.map(|(on, buffer)| (pid(on), buffer))
			.into(),
		units: (units.into_iter())
			.map(|(release, _, keyframe, unit)| (release, keyframe, unit))
			.collect(),
	}
}

/// Packets of a table of `len` bytes on `pid`.
fn table(pid: Pid, id: u8, len: usize) -> Vec<u8> {
	let mut section = vec![0; len];
	section[..3].copy_from_slice(&[id, 0xb0 | (len >> 8) as u8, len as u8 - 3]);
	let mut packets = Vec::new();
	section_packets(&mut packets, pid, &section, false).expect("a section of its own length");
	packets
}

fn units(_: Output) -> u64 {
	100 + 2 * 94
}

/// Export the program as it is pushed: tables ahead of each keyframe, and an SDT.
#[bench(args = [Output::Padded, Output::Unpadded], setup = program, items = units)]
fn export(program: Program) -> usize {
	let pid = |value| Pid::new(value).expect("13 bits");
	let mut schedule = Schedule::<()>::new(WINDOW);
	schedule.set_rate(program.rate).expect("a rate with room for media");
	for &(pid, buffer) in &program.buffers {
		schedule.set_buffer(pid, buffer).expect("a buffer that drains");
	}
	let tables = [table(Pid::PAT, 0, 16), table(pid(PMT), 2, 60)].concat();
	let psi = Arc::new(Psi::new(tables, pid(VIDEO)).expect("whole packets"));
	let sdt = Si::new(table(pid(SDT), 0x42, 80), Duration::from_millis(1_000));
	schedule
		.set_si((pid(SDT), 0x42), sdt, Duration::ZERO)
		.expect("a PID of its own");

	let mut bytes = 0;
	let mut lay = |schedule: &mut Schedule, known: Option<u128>| {
		while let Some(mut slot) = schedule.advance(known, false).expect("a rate that carries it") {
			let clock = adaptation_packet(pid(VIDEO), Some(schedule.on_wire(slot.pcr)));
			bytes += slot.layout(&clock, &NULL_PACKET).0.len();
		}
	};
	for (at, (release, keyframe, unit)) in program.units.into_iter().enumerate() {
		lay(&mut schedule, Some(release));
		if at == 0 || keyframe {
			schedule.lead(Tables::new(psi.clone(), program.rate));
		}
		schedule.push(unit).expect("a unit its buffer holds");
	}
	lay(&mut schedule, None);
	bytes
}

fn main() {
	swole::main();
}
