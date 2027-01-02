//! Refuse a core allocation on the calling thread. The Rust shells still use ordinary collections,
//! so target either the first allocation in a call or the one that builds a PAT. The allocator
//! applies to the whole binary, hence a test of its own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kodecs_mpegts::Error;
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::health::Continuation;
use kodecs_mpegts::packet::{PatReader, Pid, SectionReassembler, VersionNumber};
use kodecs_mpegts::pes::{Carriage, Header, Pes, Sections, Staging};
use kodecs_mpegts::psi::{self, Association, Es, Pat, PatUpdate, Pmt};
use kodecs_mpegts::release_clock::{self, Clock};
use kodecs_mpegts::schedule::{self, Psi, Schedule, Si, Tables, Timing, Unit};
use kodecs_mpegts::step::{Routes, Step, Steps, Verdict};
use kodecs_mpegts::video::{Assembly, Codec};
use kodecs_mpegts::write::{NULL_PACKET, PesUnit, pes_packets, section_packets, whole_pes_packets};

#[derive(Clone, Copy)]
enum Refuse {
	Next,
	After(usize),
	// The core reserves exactly one [program number, PID] for our single-program PAT.
	Program,
}

thread_local! {
	/// Refuse the next matching allocation of this thread. `const`, so the allocator reads it without allocating.
	static REFUSE: Cell<Option<Refuse>> = const { Cell::new(None) };
}

struct Refusing;

fn refused(size: usize, align: usize) -> bool {
	// `try_with`, because TLS is unavailable while a thread is being torn down.
	REFUSE
		.try_with(|refuse| {
			let program = Layout::new::<[u16; 2]>();
			match refuse.get() {
				Some(Refuse::Next) => {
					refuse.set(None);
					true
				}
				Some(Refuse::After(0)) => {
					refuse.set(None);
					true
				}
				Some(Refuse::After(n)) => {
					refuse.set(Some(Refuse::After(n - 1)));
					false
				}
				Some(Refuse::Program) if size == program.size() && align == program.align() => {
					refuse.set(None);
					true
				}
				_ => false,
			}
		})
		.unwrap_or(false)
}

// SAFETY: every call forwards to the system allocator unchanged or fails with null, as the contract allows.
unsafe impl GlobalAlloc for Refusing {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		if refused(layout.size(), layout.align()) {
			return std::ptr::null_mut();
		}
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.alloc(layout) }
	}

	unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
		if refused(size, layout.align()) {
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
	refusing(Refuse::Next, f)
}

fn refusing<R>(matches: Refuse, f: impl FnOnce() -> R) -> R {
	REFUSE.set(Some(matches));
	let result = f();
	assert!(REFUSE.take().is_none(), "nothing was allocated");
	result
}

fn try_refusing<R>(matches: Refuse, f: impl FnOnce() -> R) -> (R, bool) {
	REFUSE.set(Some(matches));
	let result = f();
	let fired = REFUSE.take().is_none();
	(result, fired)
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

/// A failed section never appends any bytes, and a failed PAT still counts as new on retry.
#[test]
fn public_readers_report_oom_and_retry() {
	let tables = tables();
	let packet = tables.first_chunk::<188>().unwrap();
	let mut reader = SectionReassembler::default();
	let mut sections = vec![vec![7]];
	assert!(matches!(
		starved(|| reader.push(packet, Continuation::Contiguous, &mut sections)),
		Err(Error::OutOfMemory)
	));
	assert_eq!(sections, [vec![7]]);
	reader.push(packet, Continuation::Contiguous, &mut sections).unwrap();
	assert_eq!(sections[1], psi::encode_pat(&pat(), version()).unwrap());

	let mut reader = PatReader::default();
	let mut push = || reader.push(packet, Continuation::Contiguous, &mut 0);
	assert!(matches!(refusing(Refuse::Program, &mut push), Err(Error::OutOfMemory)));
	assert_eq!(push().unwrap(), Some(PatUpdate::Changed(pat())));

	let mut demux = Demux::default();
	demux.push(&tables, Instant::now().into());
	let mut steps = Steps::default();
	let listed = std::collections::HashMap::new();
	let mut routes = Routes::new(&listed, &|_| false);
	routes.identity = Some((2, 1));
	let mut judge = || steps.judge(&demux, &routes);
	assert!(matches!(refusing(Refuse::Program, &mut judge), Err(Error::OutOfMemory)));
	assert_eq!(
		judge().unwrap(),
		Verdict::Restart(Step::Identity {
			transport_stream_id: 1,
			program_number: 1
		})
	);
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

/// One fragment on PID 0. Adaptation stuffing keeps the section split exactly at the chosen byte.
fn fragment(cc: u8, start: bool, payload: &[u8]) -> [u8; 188] {
	let mut packet = [0xff; 188];
	packet[..6].copy_from_slice(&[0x47, u8::from(start) << 6, 0, 0x30 | cc, (183 - payload.len()) as u8, 0]);
	packet[188 - payload.len()..].copy_from_slice(payload);
	packet
}

/// Losing a prefix held from the previous read leaves the PMT and PCR undiscovered.
fn retry_probe(first: Vec<u8>, mut rest: Vec<u8>) {
	use kodecs_mpegts::write::adaptation_packet;
	rest.extend(adaptation_packet(pid(VIDEO), Some(0)));
	rest.extend(adaptation_packet(pid(VIDEO), Some(270_000)));
	let now = Instant::now();
	let input = || release_clock::Input::new(rest.clone().into(), now, 2);
	let run = |fail| {
		let mut clock = Clock::default();
		clock
			.push(release_clock::Input::new(first.clone().into(), now, 1))
			.unwrap();
		if fail {
			let frame = input();
			let result = refusing(Refuse::Program, || clock.push(frame));
			assert!(matches!(result, Err(Error::OutOfMemory)));
			assert_eq!(clock.held().collect::<Vec<_>>(), [(None, &first[..])]);
		}
		clock.push(input()).unwrap();
		let mut runs = Vec::new();
		while let Some(run) = clock.next(false).unwrap() {
			runs.push((run.payload, run.timestamp, run.pcr_pid, run.attached));
		}
		runs
	};
	let expected = run(false);
	assert_eq!(expected.first().unwrap().2, Some(pid(VIDEO)));
	assert_eq!(run(true), expected);
}

#[test]
fn a_release_clock_retries_a_split_pat() {
	let section = psi::encode_pat(&pat(), version()).unwrap();
	let first = fragment(0, true, &[&[0][..], &section[..8]].concat());
	// Only the third packet completes the PAT and allocates its program.
	let mut rest = [
		fragment(1, false, &section[8..10]),
		fragment(2, false, &section[10..12]),
		fragment(3, false, &section[12..]),
	]
	.concat();
	rest.extend_from_slice(&tables()[188..]);
	retry_probe(first.to_vec(), rest);
}

#[test]
fn a_release_clock_retries_a_split_pmt() {
	let section = psi::encode_pmt(&pmt(), version()).unwrap();
	let pmt_fragment = |cc, start, data: &[u8]| {
		let mut packet = fragment(cc, start, data);
		packet[2] = PMT as u8;
		packet
	};
	let mut first = tables()[..188].to_vec();
	first.extend(pmt_fragment(0, true, &[&[0][..], &section[..8]].concat()));
	// Advance the PMT twice before the next PAT version runs out of memory.
	let mut rest = [
		pmt_fragment(1, false, &section[8..10]),
		pmt_fragment(2, false, &section[10..12]),
	]
	.concat();
	let new = psi::encode_pat(&pat(), VersionNumber::from_u8(1).unwrap()).unwrap();
	rest.extend(fragment(1, true, &[&[0][..], &new].concat()));
	rest.extend(pmt_fragment(3, false, &section[12..]));
	retry_probe(first, rest);
}

/// The pointer field finishes a valid section only if the reader bridges a counter gap.
/// Even when retry sees a fresh counter, the lost prefix must already be gone.
#[test]
fn a_gap_survives_a_refused_packet() {
	let section = psi::encode_pat(&pat(), version()).unwrap();
	let first = fragment(0, true, &[&[0][..], &section[..8]].concat());
	let next = fragment(2, true, &[&[8][..], &section[8..], &section].concat());
	let mut reader = Sections::new(Arc::default());
	assert!(
		reader
			.push(&first, Continuation::Contiguous, 0, None)
			.unwrap()
			.is_empty()
	);
	assert!(matches!(
		starved(|| reader.push(&next, Continuation::Broken, 188, None)),
		Err(Error::OutOfMemory)
	));
	let completed = reader.push(&next, Continuation::Contiguous, 188, None).unwrap();
	assert_eq!(completed.len(), 1);
	assert_eq!(completed[0].data(), &section[..]);
}

/// A retransmission is still a duplicate on retry. Counting its bytes twice would
/// spoil the new PAT's CRC and leave the clock waiting on the old PCR PID.
#[test]
fn a_release_clock_retries_a_duplicate_pat_fragment() {
	use kodecs_mpegts::write::adaptation_packet;
	let mut next_pat = pat();
	let next_pid = pid(PMT + 1);
	next_pat.programs[0].pmt_pid = next_pid;
	let section = psi::encode_pat(&next_pat, VersionNumber::from_u8(1).unwrap()).unwrap();
	let first = fragment(1, true, &[&[0][..], &section[..8]].concat());
	let middle = fragment(2, false, &section[8..12]);
	let last = fragment(3, false, &section[12..]);
	let mut next_pmt = pmt();
	let clock_pid = pid(VIDEO + 1);
	next_pmt.pcr_pid = Some(clock_pid);
	let mut rest = [middle, last].concat();
	section_packets(
		&mut rest,
		next_pid,
		&psi::encode_pmt(&next_pmt, version()).unwrap(),
		false,
	)
	.unwrap();
	rest.extend(adaptation_packet(clock_pid, Some(0)));
	rest.extend(adaptation_packet(clock_pid, Some(270_000)));
	let input = |bytes: Vec<u8>| release_clock::Input::new(bytes.into(), Instant::now(), ());
	let read = |fail| {
		let mut clock = Clock::default();
		clock
			.push(input([tables(), first.to_vec(), middle.to_vec()].concat()))
			.unwrap();
		assert!(clock.next(false).unwrap().is_none());
		clock.push(input(rest.clone())).unwrap();
		if fail {
			assert!(matches!(starved(|| clock.next(false)), Err(Error::OutOfMemory)));
		}
		let mut runs = Vec::new();
		while let Some(run) = clock.next(false).unwrap() {
			runs.push((run.payload, run.timestamp, run.pcr_pid));
		}
		runs
	};
	let expected = read(false);
	assert_eq!(expected.last().unwrap().2, Some(clock_pid));
	assert_eq!(read(true), expected);
}

/// If the old prefix survives the gap, the pointer on retry would complete a PAT
/// naming the null PID and reject the read.
#[test]
fn a_release_clock_never_bridges_a_gap_on_retry() {
	let mut invalid = pat();
	invalid.programs[0].pmt_pid = Pid::NULL;
	let section = psi::encode_pat(&invalid, VersionNumber::from_u8(1).unwrap()).unwrap();
	let partial = fragment(1, true, &[&[0][..], &section[..8]].concat());
	// The fresh section allocates, but its table ID doesn't change the PAT.
	let other = psi::encode_pmt(&pmt(), version()).unwrap();
	let packet = |cc| fragment(cc, true, &[&[8][..], &section[8..], &other].concat());
	let input = |bytes: Vec<u8>| release_clock::Input::new(bytes.into(), Instant::now(), ());
	let mut clock = Clock::default();
	clock.push(input([tables(), partial.to_vec()].concat())).unwrap();
	assert!(clock.next(false).unwrap().is_none());
	clock.push(input(packet(3).to_vec())).unwrap();
	assert!(matches!(starved(|| clock.next(false)), Err(Error::OutOfMemory)));
	assert!(clock.next(false).unwrap().is_none());

	// With the adjacent counter the very same bytes do finish the invalid PAT.
	clock
		.push(input(
			[fragment(4, true, &[&[0][..], &section[..8]].concat()), packet(5)].concat(),
		))
		.unwrap();
	assert!(matches!(clock.next(false), Err(Error::Malformed(_))));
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

/// Output-vector allocation failure in `Sections::push` must preserve a previously buffered
/// partial section so retrying the completing continuation still yields the whole section.
#[test]
fn sections_push_preserves_partial_prefix_on_output_oom() {
	let section = psi::encode_pat(&pat(), version()).unwrap();
	let first = fragment(0, true, &[&[0][..], &section[..8]].concat());
	let rest = fragment(1, false, &section[8..]);
	let mut saw_oom = 0usize;
	for fail_at in 0..16usize {
		let mut reader = Sections::new(Arc::default());
		assert!(
			reader
				.push(&first, Continuation::Contiguous, 0, None)
				.unwrap()
				.is_empty()
		);
		let (res, fired) = try_refusing(Refuse::After(fail_at), || {
			reader.push(&rest, Continuation::Contiguous, 188, None)
		});
		if !fired {
			assert_eq!(res.unwrap().len(), 1);
			break;
		}
		assert!(matches!(res, Err(Error::OutOfMemory)), "fail_at={fail_at}");
		saw_oom += 1;
		let completed = reader.push(&rest, Continuation::Contiguous, 188, None).unwrap();
		assert_eq!(completed.len(), 1, "partial prefix lost on OOM (fail_at={fail_at})");
		assert_eq!(completed[0].data(), &section[..]);
	}
	assert!(
		saw_oom >= 3,
		"expected multiple OOM points including output vec, saw {saw_oom}"
	);
}

/// Like `a_gap_survives_a_refused_packet`, but for `SectionReassembler::push` directly: a
/// refused packet after a continuity gap must already have discarded the lost prefix.
#[test]
fn section_reassembler_gap_survives_a_refused_packet() {
	let section = psi::encode_pat(&pat(), version()).unwrap();
	let first = fragment(0, true, &[&[0][..], &section[..8]].concat());
	let next = fragment(2, true, &[&[8][..], &section[8..], &section].concat());
	let mut reader = SectionReassembler::default();
	let mut out = Vec::new();
	reader.push(&first, Continuation::Contiguous, &mut out).unwrap();
	assert!(out.is_empty());
	assert!(matches!(
		starved(|| reader.push(&next, Continuation::Broken, &mut out)),
		Err(Error::OutOfMemory)
	));
	assert!(out.is_empty());
	reader.push(&next, Continuation::Contiguous, &mut out).unwrap();
	assert_eq!(out, vec![section.to_vec()]);
}

#[test]
fn failed_video_join_and_prefix_expansion_are_retryable() {
	let staging = Arc::<Staging>::default();
	let pending = |data: &[u8]| {
		let mut packet = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0];
		packet.extend_from_slice(data);
		let start = psi::PesStart::parse(&packet).unwrap();
		Pes::start(staging.clone(), &start, Some(0), Carriage::Payload).unwrap()
	};
	let mut assembly = Assembly::new(Codec::Avc);
	assembly.push(pending(&[0, 0, 1, 0x65, 0x80])).unwrap();
	assert!(assembly.next(false).unwrap().is_none());
	let extra = pending(&[0x55; 128]);
	assert!(matches!(starved(|| assembly.push(extra)), Err(Error::OutOfMemory)));
	assembly.push(pending(&[0x66])).unwrap();
	assert!(matches!(starved(|| assembly.next(true)), Err(Error::OutOfMemory)));
	let (unit, refused) = try_refusing(Refuse::After(1), || assembly.next(true));
	assert!(!refused, "freezing the expanded prefix allocated again");
	assert_eq!(unit.unwrap().unwrap().data.as_ref(), &[0, 0, 0, 1, 0x65, 0x80, 0x66]);
	assert!(assembly.next(true).unwrap().is_none());
}

#[test]
fn failed_picture_compaction_preserves_an_explicit_end() {
	let staging = Arc::<Staging>::default();
	let mut packet = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0, 0];
	let picture = [0, 0, 0, 1, 0x65, 0x80, 0x33, 0x44, 0, 0, 0, 1, 10];
	packet.extend_from_slice(&picture[..8]);
	let start = psi::PesStart::parse(&packet).unwrap();
	let mut pes = Pes::start(staging, &start, Some(123), Carriage::Payload).unwrap();
	pes.push(&picture[8..]).unwrap();
	let mut assembly = Assembly::new(Codec::Avc);
	assembly.push(pes).unwrap();
	assert!(matches!(starved(|| assembly.next(true)), Err(Error::OutOfMemory)));
	let unit = assembly.next(true).unwrap().unwrap();
	assert_eq!(unit.data.as_ref(), picture);
	assert_eq!(unit.pts, Some(kodecs_mpegts::video::Timestamp::Ticks(123)));
	assert!(unit.end_sequence);
	assert!(assembly.next(true).unwrap().is_none());
}
