//! The core reports an allocation the system refuses. The shells' own still abort, so each case refuses
//! the first one of a call that starts in the core. Refusing them needs the whole binary, hence a test of
//! its own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kodecs_mpegts::Error;
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::packet::{Pid, VersionNumber};
use kodecs_mpegts::pes::{Carriage, Header, Pes, Staging};
use kodecs_mpegts::psi::{self, Association, Es, Pat, PatUpdate, Pmt};
use kodecs_mpegts::schedule::{self, Psi, Schedule, Si, Tables, Timing, Unit};
use kodecs_mpegts::video::{Assembly, Codec};
use kodecs_mpegts::write::{NULL_PACKET, PesUnit, pes_packets, section_packets};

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
