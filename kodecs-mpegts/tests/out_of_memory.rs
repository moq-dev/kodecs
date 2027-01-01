//! The core reports an allocation the system refuses. The shells' own still abort, so each case refuses
//! the first one of a call that starts in the core. Refusing them needs the whole binary, hence a test of
//! its own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kodecs_mpegts::Error;
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::health::Continuation;
use kodecs_mpegts::packet::{Pid, VersionNumber};
use kodecs_mpegts::pes::{Carriage, Header, Pes, Sections, Staging};
use kodecs_mpegts::psi::{self, Association, Es, Pat, PatUpdate, Pmt};
use kodecs_mpegts::release_clock::{self, Clock};
use kodecs_mpegts::schedule::{self, Psi, Schedule, Si, Tables, Timing, Unit};
use kodecs_mpegts::video::{Assembly, Codec};
use kodecs_mpegts::write::{NULL_PACKET, PesUnit, pes_packets, section_packets, whole_pes_packets};

thread_local! {
	/// Refuse the next allocation of this thread. `const`, so the allocator reads it without allocating.
	static REFUSE: Cell<bool> = const { Cell::new(false) };
}

struct Refusing;

fn refused() -> bool {
	// `try_with`, because TLS is unavailable while a thread is being torn down.
	REFUSE.try_with(|refuse| refuse.replace(false)).unwrap_or(false)
}

// SAFETY: every call forwards to the system allocator unchanged or fails with null, as the contract allows.
unsafe impl GlobalAlloc for Refusing {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		if refused() {
			return std::ptr::null_mut();
		}
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.alloc(layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
		if refused() {
			return std::ptr::null_mut();
		}
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.realloc(ptr, layout, size) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Refusing = Refusing;

/// What `f` returns when its first allocation fails.
fn starved<R>(f: impl FnOnce() -> R) -> R {
	REFUSE.set(true);
	let result = f();
	assert!(!REFUSE.replace(false), "nothing was allocated");
	result
}

const VIDEO: u16 = 0x100;
const PMT: u16 = 0x20;

fn pid(pid: u16) -> Pid {
	Pid::new(pid).unwrap()
}

fn version() -> VersionNumber {
	VersionNumber::from_u8(0).unwrap()
}

fn pat() -> Pat {
	Pat {
		transport_stream_id: 1,
		programs: vec![Association {
			program_number: 1,
			pmt_pid: pid(PMT),
		}],
	}
}

fn pmt() -> Pmt {
	Pmt {
		program_number: 1,
		pcr_pid: Some(pid(VIDEO)),
		program_info: Vec::new(),
		streams: vec![Es {
			stream_type: 0x1b,
			pid: pid(VIDEO),
			descriptors: Vec::new(),
		}],
	}
}

fn tables() -> Vec<u8> {
	let mut packets = Vec::new();
	section_packets(
		&mut packets,
		Pid::PAT,
		&psi::encode_pat(&pat(), version()).unwrap(),
		false,
	)
	.unwrap();
	section_packets(
		&mut packets,
		pid(PMT),
		&psi::encode_pmt(&pmt(), version()).unwrap(),
		false,
	)
	.unwrap();
	packets
}

#[test]
fn sections_report_it() {
	let (pat, pmt) = (pat(), pmt());
	assert!(matches!(
		starved(|| psi::encode_pat(&pat, version())),
		Err(Error::OutOfMemory)
	));
	assert!(matches!(
		starved(|| psi::encode_pmt(&pmt, version())),
		Err(Error::OutOfMemory)
	));
	assert_eq!(Error::OutOfMemory.to_string(), "out of memory");
}

/// A PAT only partly followed says nothing certain of the packets behind it.
#[test]
fn a_demux_keeps_failing() {
	let mut demux = Demux::default();
	demux.push(&[tables(), NULL_PACKET.to_vec()].concat(), Instant::now().into());
	let first = demux.next().unwrap().unwrap();
	assert!(matches!(first.pat, Some(PatUpdate::Changed(_))));
	assert!(matches!(starved(|| demux.next().map(|_| ())), Err(Error::OutOfMemory)));
	for _ in 0..3 {
		assert!(matches!(demux.next(), Err(Error::OutOfMemory)));
	}
}

/// Nor can it follow one of which it lost a section.
#[test]
fn a_demux_fails_past_a_section_it_lost() {
	let mut demux = Demux::default();
	// The first packet on a PID also grows the shell's maps.
	let mut repeat = tables();
	repeat[3] |= 1;
	demux.push(&[tables(), repeat].concat(), Instant::now().into());
	for _ in 0..2 {
		demux.next().unwrap().unwrap();
	}
	assert!(matches!(starved(|| demux.next().map(|_| ())), Err(Error::OutOfMemory)));
	assert!(matches!(demux.next(), Err(Error::OutOfMemory)));
}

/// What was written before stands, alone.
#[test]
fn the_writers_write_all_or_nothing() {
	type Write<'a> = &'a dyn Fn(&mut Vec<u8>) -> kodecs_mpegts::Result<()>;
	let (unit, bytes) = (PesUnit::video(pid(VIDEO), 0), [0, 0, 1, 7]);
	let writes: [Write<'_>; 3] = [
		&|out| pes_packets(out, &unit, &bytes, false),
		&|out| whole_pes_packets(out, pid(VIDEO), &bytes, false),
		&|out| section_packets(out, pid(PMT), &bytes, false),
	];
	for write in writes {
		let mut out = vec![7];
		out.shrink_to_fit();
		assert!(matches!(starved(|| write(&mut out)), Err(Error::OutOfMemory)));
		assert_eq!(out, [7]);
		write(&mut out).unwrap();
		assert_eq!(out.len(), 189);
	}
}

/// A packet refused can be pushed again, as if for the first time.
#[test]
fn a_reader_takes_the_packet_again() {
	let tables = tables();
	let (packets, _) = tables.as_chunks::<188>();
	let mut sections = Sections::new(Arc::default());
	let mut push = || sections.push(&packets[1], Continuation::Contiguous, 0, None);
	assert!(matches!(starved(&mut push).map(|_| ()), Err(Error::OutOfMemory)));
	assert_eq!(push().unwrap().len(), 1);

	let mut pes = Vec::new();
	pes_packets(&mut pes, &PesUnit::video(pid(VIDEO), 0), &[1, 2, 3], false).unwrap();
	let staging = Arc::<Staging>::default();
	let mut header = Header::new(staging.clone(), None);
	assert!(matches!(
		starved(|| header.push(payload(&pes)).map(|_| ())),
		Err(Error::OutOfMemory)
	));
	let start = header.push(payload(&pes)).unwrap().unwrap();
	assert!(matches!(
		starved(|| Pes::start(staging.clone(), &start, None, Carriage::Payload).map(|_| ())),
		Err(Error::OutOfMemory)
	));
	let mut unit = Pes::start(staging, &start, None, Carriage::Payload).unwrap();
	let more = [4; 4096];
	assert!(matches!(starved(|| unit.push(&more)), Err(Error::OutOfMemory)));
	assert_eq!(unit.data(), [1, 2, 3]);
	unit.push(&more).unwrap();
	assert_eq!(unit.data().len(), 3 + more.len());
}

/// The table refused is still read from the same packet, not taken for a repeat of itself.
#[test]
fn a_release_clock_reads_its_tables_again() {
	let mut clock = Clock::<()>::default();
	clock.declare(None, Some(2)).unwrap();
	let input = |packets: Vec<u8>| release_clock::Input::new(packets.into(), Instant::now(), ());
	// The first packet on a PID also grows the shell's maps.
	clock.push(input(tables())).unwrap();
	// A PAT whose reading shows: the clock refuses the PID it gives program 2.
	let refused = Pat {
		transport_stream_id: 1,
		programs: vec![Association {
			program_number: 2,
			pmt_pid: Pid::NULL,
		}],
	};
	let section = psi::encode_pat(&refused, VersionNumber::from_u8(1).unwrap()).unwrap();
	let mut packets = Vec::new();
	section_packets(&mut packets, Pid::PAT, &section, false).unwrap();
	packets[3] |= 1;
	let frame = input(packets.clone());
	assert!(matches!(starved(|| clock.push(frame)), Err(Error::OutOfMemory)));
	assert!(matches!(clock.push(input(packets)), Err(Error::Malformed(_))));
}

#[test]
fn an_assembly_reports_it() {
	let mut packets = Vec::new();
	let nal = [0, 0, 0, 1, 0x65, 0x88];
	pes_packets(&mut packets, &PesUnit::video(pid(VIDEO), 0), &nal, false).unwrap();
	let staging = Arc::<Staging>::default();
	let mut header = Header::new(staging.clone(), None);
	let start = header.push(payload(&packets)).unwrap().unwrap();
	let pes = Pes::start(staging, &start, Some(0), Carriage::Payload).unwrap();
	let mut assembly = Assembly::new(Codec::Avc);
	assert!(matches!(starved(|| assembly.push(pes)), Err(Error::OutOfMemory)));
}

/// The payload of the first of `packets`.
fn payload(packets: &[u8]) -> &[u8] {
	let field = if packets[3] & 0x20 == 0 {
		0
	} else {
		1 + usize::from(packets[4])
	};
	&packets[4 + field..188]
}

fn led(psi: &Arc<Psi>) -> Tables {
	Tables::new(psi.clone(), None)
}

fn media() -> Unit {
	let mut packet = NULL_PACKET;
	packet[1..3].copy_from_slice(&VIDEO.to_be_bytes());
	let at = Duration::from_millis(100);
	Unit::new(pid(VIDEO), Timing { by: at, decode: at }, packet.to_vec())
}

/// Every step of a schedule that can run out ends its timeline, and clearing it starts one that works.
#[test]
fn a_schedule_fails_until_cleared() {
	type Step = fn(&mut Schedule, &Arc<Psi>) -> Result<(), schedule::Error>;
	let psi = Arc::new(Psi::new(tables(), pid(VIDEO)).unwrap());
	let steps: [(&str, Step); 5] = [
		("lead", |schedule, psi| {
			// It has no result of its own, so what it leads is refused.
			let tables = led(psi);
			starved(|| schedule.lead(tables));
			schedule.push(media())
		}),
		("push", |schedule, _| {
			let unit = media();
			starved(|| schedule.push(unit))
		}),
		("clock_only", |schedule, psi| {
			let psi = psi.clone();
			starved(|| schedule.clock_only(psi))
		}),
		("set_si", |schedule, _| {
			let si = Si::new(NULL_PACKET.to_vec(), Duration::from_secs(1));
			starved(|| schedule.set_si((Pid::NULL, 0x42), si, Duration::ZERO))
		}),
		("advance", |schedule, psi| {
			schedule.lead(led(psi));
			schedule.push(media())?;
			starved(|| schedule.advance(None, false).map(|_| ()))
		}),
	];
	for (name, step) in steps {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		let out = |result: Result<(), schedule::Error>| matches!(result, Err(schedule::Error::OutOfMemory));
		assert!(out(step(&mut schedule, &psi)), "{name}");
		schedule.lead(led(&psi));
		assert!(out(schedule.push(media())), "{name}: push");
		assert!(out(schedule.clock_only(psi.clone())), "{name}: clock_only");
		assert!(out(schedule.advance(None, false).map(|_| ())), "{name}: advance");
		schedule.clear();
		schedule.lead(led(&psi));
		schedule.push(media()).unwrap();
		let mut laid = (0, 0);
		while let Some(slot) = schedule.advance(None, false).unwrap() {
			laid = (laid.0 + slot.units.len(), laid.1 + usize::from(slot.tables.is_some()));
		}
		assert_eq!((laid.0, laid.1 > 0), (1, true), "{name}: after clearing it");
	}
}
