//! What reading a program association table costs, counted in bytes allocated. A counting
//! allocator needs the whole binary, hence a test of its own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;

use kodecs_mpegts::clock::PCR_HZ;
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::packet::{PACKET_SIZE, Pid};
use kodecs_mpegts::release_clock::{Clock, Input};
use kodecs_mpegts::step::{Routes, Steps, Verdict};
use kodecs_mpegts::write::{NULL_PACKET, adaptation_packet, section_packets};

thread_local! {
	/// Bytes allocated by this thread. `const`, so the allocator reads it without allocating.
	static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: counting only. Every call forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		// `try_with`, because TLS is unavailable while a thread is being torn down.
		let _ = ALLOCATED.try_with(|bytes| bytes.set(bytes.get() + layout.size()));
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const CLOCK: u16 = 0x1ff;

fn clock_pid() -> Pid {
	Pid::new(CLOCK).unwrap()
}

/// The packets measured once a table is in force.
const PACKETS: usize = 64;

/// Section `number` of a 256-section PAT holding `entries` network PIDs.
fn section(number: u8, entries: usize) -> Vec<u8> {
	let length = 9 + 4 * entries;
	let mut section = vec![0x00, 0xb0 | (length >> 8) as u8, length as u8];
	section.extend_from_slice(&[0, 1, 0xc1, number, 255]);
	section.extend([0, 0, 0xe0, 0x10].repeat(entries));
	section.extend_from_slice(
		&crc::Crc::<u32>::new(&crc::CRC_32_MPEG_2)
			.checksum(&section)
			.to_be_bytes(),
	);
	section
}

fn renumber(packets: &mut [u8], cc: &mut u8) {
	for packet in packets.as_chunks_mut::<PACKET_SIZE>().0 {
		packet[3] = packet[3] & 0xf0 | *cc;
		*cc = (*cc + 1) & 0x0f;
	}
}

/// The packets putting a table in force, `entries` in each section but the empty last one, then
/// [`PACKETS`] that each repeat the last section fifteen times.
fn streams(entries: usize) -> (Vec<u8>, Vec<u8>) {
	let mut cc = 0;
	let mut opening = Vec::new();
	for number in 0..=255 {
		let entries = if number == 255 { 0 } else { entries };
		section_packets(&mut opening, Pid::PAT, &section(number, entries), false).unwrap();
	}
	renumber(&mut opening, &mut cc);
	let mut packet = vec![0x47, 0x40, 0, 0x10, 0];
	packet.extend(section(255, 0).repeat(15));
	packet.resize(PACKET_SIZE, 0xff);
	let mut repeats = packet.repeat(PACKETS);
	renumber(&mut repeats, &mut cc);
	(opening, repeats)
}

/// The bytes `f` allocates.
fn allocated(f: impl FnOnce()) -> usize {
	let before = ALLOCATED.get();
	f();
	ALLOCATED.get() - before
}

/// Read `ts` as an import does, judging each packet before it routes.
fn import(demux: &mut Demux, steps: &mut Steps, ts: &[u8]) {
	demux.push(ts, Instant::now().into());
	let listed = HashMap::new();
	let mut routes = Routes::new(&listed, &|_| false);
	routes.pcr_pid = Some(clock_pid());
	loop {
		match steps.judge(demux, &routes) {
			Verdict::Route => {
				if demux.next().is_none() {
					break;
				}
			}
			Verdict::Hold => break,
			Verdict::Restart(step) => panic!("{step}"),
		}
	}
	demux.drain();
}

fn assert_independent(cost: impl Fn(usize) -> usize) {
	assert_eq!(cost(253), cost(1));
}

#[test]
fn a_repeated_section_costs_what_its_packet_holds() {
	assert_independent(|entries| {
		let (opening, repeats) = streams(entries);
		let (mut demux, mut steps) = (Demux::new(false), Steps::default());
		import(&mut demux, &mut steps, &opening);
		// Once over, so every buffer has its size.
		import(&mut demux, &mut steps, &repeats);
		allocated(|| import(&mut demux, &mut steps, &repeats))
	});
}

/// Each clock step has the PAT read ahead of it, from where routing left it.
#[test]
fn reading_ahead_costs_what_its_packets_hold() {
	assert_independent(|entries| {
		let (opening, repeats) = streams(entries);
		let mut ts = Vec::new();
		for (at, packet) in repeats.as_chunks::<PACKET_SIZE>().0.iter().enumerate() {
			// The clock steps back alone, and a second later no stream has stepped with it.
			let clock = PCR_HZ * 10 * (PACKETS - at) as u64;
			ts.extend(adaptation_packet(clock_pid(), Some(clock)));
			ts.extend_from_slice(packet);
			ts.extend(adaptation_packet(clock_pid(), Some(clock + PCR_HZ)));
		}
		let (mut demux, mut steps) = (Demux::new(false), Steps::default());
		import(&mut demux, &mut steps, &opening);
		import(&mut demux, &mut steps, &repeats);
		import(
			&mut demux,
			&mut steps,
			&adaptation_packet(clock_pid(), Some(PCR_HZ * 10 * (PACKETS + 1) as u64)),
		);
		allocated(|| import(&mut demux, &mut steps, &ts))
	});
}

#[test]
fn the_release_clock_costs_what_its_packets_hold() {
	let input = |payload: Vec<u8>| Input::new(payload.into(), Instant::now(), ());
	assert_independent(|entries| {
		let (opening, repeats) = streams(entries);
		let mut clock = Clock::<()>::default();
		clock.push(input(opening)).unwrap();
		clock.push(input(repeats.clone())).unwrap();
		let repeats = input([repeats, NULL_PACKET.to_vec()].concat());
		allocated(|| clock.push(repeats).unwrap())
	});
}
