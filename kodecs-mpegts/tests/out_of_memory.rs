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

/// Every allocation point during multi-packet `release_clock::Clock::push` and `next`
/// (including split PAT/PMT probing and mid-stream table updates) must fail atomically
/// with `Error::OutOfMemory` and produce byte-identical runs on retry.
#[test]
fn release_clock_exhaustive_oom_retry_matches_unstarved() {
	use kodecs_mpegts::write::adaptation_packet;
	let pat_sec = psi::encode_pat(&pat(), version()).unwrap();
	let pmt_sec = psi::encode_pmt(&pmt(), version()).unwrap();
	let mut pmt2 = pmt();
	pmt2.pcr_pid = Some(pid(VIDEO + 1));
	let pmt2_sec = psi::encode_pmt(&pmt2, VersionNumber::from_u8(1).unwrap()).unwrap();
	let pmt_frag = |cc, start, data: &[u8]| {
		let mut p = fragment(cc, start, data);
		p[2] = PMT as u8;
		p
	};
	let chunks: Vec<Vec<u8>> = vec![
		[
			fragment(0, true, &[&[0][..], &pat_sec[..8]].concat()),
			fragment(1, false, &pat_sec[8..]),
		]
		.concat(),
		[
			pmt_frag(0, true, &[&[0][..], &pmt_sec[..10]].concat()),
			pmt_frag(1, false, &pmt_sec[10..]),
			adaptation_packet(pid(VIDEO), Some(0)),
			NULL_PACKET,
			adaptation_packet(pid(VIDEO), Some(270_000)),
		]
		.concat(),
		[
			NULL_PACKET,
			pmt_frag(2, true, &[&[0][..], &pmt2_sec].concat()),
			adaptation_packet(pid(VIDEO + 1), Some(540_000)),
			adaptation_packet(pid(VIDEO + 1), Some(810_000)),
		]
		.concat(),
	];
	let now = Instant::now();
	let run = |fail_at: Option<usize>| {
		let mut clock = Clock::<usize>::default();
		let mut runs = Vec::new();
		let mut fired = false;
		let mut alloc_budget = fail_at;
		for (idx, chunk) in chunks.iter().enumerate() {
			let make = || release_clock::Input::new(chunk.clone().into(), now, idx);
			loop {
				let input = make();
				let res = if let Some(n) = alloc_budget.take() {
					let (r, hit) = try_refusing(Refuse::After(n), || clock.push(input));
					fired |= hit;
					r
				} else {
					clock.push(input)
				};
				match res {
					Ok(()) => break,
					Err(Error::OutOfMemory) => continue,
					Err(other) => panic!("unexpected push error: {other}"),
				}
			}
			loop {
				let res = if let Some(n) = alloc_budget.take() {
					let (r, hit) = try_refusing(Refuse::After(n), || clock.next(false));
					fired |= hit;
					r
				} else {
					clock.next(false)
				};
				match res {
					Ok(Some(run)) => runs.push((
						run.payload.to_vec(),
						run.timestamp,
						run.restart,
						run.after_loss,
						run.provisional,
						run.pcr_pid,
						run.attached,
					)),
					Ok(None) => break,
					Err(Error::OutOfMemory) => continue,
					Err(other) => panic!("unexpected next error: {other}"),
				}
			}
		}
		clock.finish().unwrap();
		while let Some(run) = clock.next(false).unwrap() {
			runs.push((
				run.payload.to_vec(),
				run.timestamp,
				run.restart,
				run.after_loss,
				run.provisional,
				run.pcr_pid,
				run.attached,
			));
		}
		(runs, fired)
	};
	let (expected, _) = run(None);
	assert!(expected.len() >= 3);
	let mut tested = 0usize;
	for fail_at in 0..48usize {
		let (got, fired) = run(Some(fail_at));
		if !fired {
			break;
		}
		assert_eq!(got, expected, "OOM retry diverged at fail_at={fail_at}");
		tested += 1;
	}
	assert!(tested >= 5, "expected >= 5 OOM refusal points, saw {tested}");
}

/// Every allocation point during `step::Steps::judge` lookahead (including PMT revision and
/// PAT reassembly during lookahead) must fail cleanly with `Error::OutOfMemory` and produce
/// identical verdicts on retry without losing lookahead state.
#[test]
fn step_exhaustive_oom_retry_matches_unstarved() {
	use kodecs_mpegts::packet::Listing;
	use kodecs_mpegts::step::{Routes, Steps, Verdict};
	use std::collections::HashMap;

	let capture = include_bytes!("../src/fuzz/captures/kyrion_mpeg2av_ac3.ts");
	let stream = capture.repeat(4);
	let now = Instant::now();

	let run = |target: Option<(usize, usize)>| {
		let mut demux = Demux::new(true);
		let mut steps = Steps::default();
		let mut identity: Option<(u16, u16)> = None;
		let mut pmt_pid: Option<Pid> = None;
		let mut pcr_pid: Option<Pid> = None;
		let mut listed: HashMap<Pid, Listing> = HashMap::new();
		let mut verdicts = Vec::new();
		let mut fired = false;
		let mut call_idx = 0usize;
		let mut armed = target;

		for chunk in stream.chunks(7 * 188) {
			demux.push(chunk, now.into());
			loop {
				let timed = |pid: Pid| listed.get(&pid).is_some_and(|l| !l.sections);
				let mut routes = Routes::new(&listed, &timed);
				routes.pcr_pid = pcr_pid;
				routes.identity = identity;
				routes.pmt_pid = pmt_pid;
				routes.program = identity.map(|(_, number)| number);
				let this_call = call_idx;
				call_idx += 1;
				let verdict = loop {
					let res = if let Some((want_call, skip_allocs)) = armed
						&& this_call >= want_call
					{
						let (r, hit) = try_refusing(Refuse::After(skip_allocs), || steps.judge(&demux, &routes));
						if hit {
							fired = true;
							armed = None;
						}
						r
					} else {
						steps.judge(&demux, &routes)
					};
					match res {
						Ok(v) => break v,
						Err(Error::OutOfMemory) => continue,
						Err(other) => panic!("unexpected step::judge error: {other}"),
					}
				};
				match verdict {
					Verdict::Hold => break,
					Verdict::Restart(step) => {
						verdicts.push((u64::MAX, Verdict::Restart(step)));
						steps = Steps::default();
						identity = None;
						pmt_pid = None;
						pcr_pid = None;
						listed.clear();
						let rest = demux.remainder();
						demux = Demux::new(true);
						for (bytes, arrival) in rest {
							demux.push(&bytes, arrival);
						}
						continue;
					}
					Verdict::Route => {
						let Some(packet) = demux.next().unwrap() else { break };
						verdicts.push((packet.offset, Verdict::Route));
						if let Some(psi::PatUpdate::Changed(pat)) = &packet.pat
							&& let Some(entry) = pat.programs.iter().find(|e| e.program_number != 0)
						{
							identity = Some((pat.transport_stream_id, entry.program_number));
							pmt_pid = Some(entry.pmt_pid);
						}
						for pmt in packet.pmts {
							let next_listed = Listing::table(pmt);
							steps.revise(&listed, &next_listed);
							listed = next_listed;
							pcr_pid = pmt.pcr_pid;
						}
					}
				}
			}
			demux.drain();
		}
		(verdicts, fired, call_idx)
	};

	let (expected, _, total_calls) = run(None);
	assert!(expected.iter().any(|(_, v)| matches!(v, Verdict::Restart(_))));
	let mut tested = 0usize;
	// Probe allocating calls spread across the stream (first seen PIDs and lookahead scans).
	for start_call in [0usize, 5, 20, 100, 155, 160, 165, 200, 320] {
		if start_call >= total_calls {
			break;
		}
		for skip in 0..8usize {
			let (got, fired, _) = run(Some((start_call, skip)));
			if !fired {
				break;
			}
			assert_eq!(
				got, expected,
				"step OOM retry diverged at start={start_call} skip={skip}"
			);
			tested += 1;
		}
	}
	assert!(tested >= 5, "expected >= 5 step OOM refusal points, saw {tested}");
}

/// Every allocation point in `schedule::Psi::new` and `schedule::Schedule::advance` (padded and
/// unpadded) must report `schedule::Error::OutOfMemory` without aborting, and clearing the
/// schedule must restore identical output.
#[test]
fn schedule_psi_and_lay_oom_handling() {
	let table_bytes = tables();
	let mut psi_ooms = 0usize;
	for fail_at in 0..16usize {
		let cloned = table_bytes.clone();
		let (res, fired) = try_refusing(Refuse::After(fail_at), || Psi::new(cloned, pid(VIDEO)));
		if !fired {
			assert!(res.is_ok());
			break;
		}
		assert!(
			matches!(res, Err(schedule::Error::OutOfMemory)),
			"Psi::new fail_at={fail_at}"
		);
		psi_ooms += 1;
	}
	assert!(psi_ooms >= 2, "expected >= 2 Psi::new OOM points, saw {psi_ooms}");

	let psi = Arc::new(Psi::new(table_bytes, pid(VIDEO)).unwrap());
	for padded in [false, true] {
		let rate = padded.then_some(20 * schedule::PACKET);
		let tables = || Tables::new(psi.clone(), rate);
		let expected = {
			let mut sched = Schedule::<u32>::new(Duration::from_millis(200));
			sched.set_rate(rate).unwrap();
			sched.lead(tables());
			sched.complete(7);
			sched.push(media()).unwrap();
			let mut out = Vec::new();
			while let Some(slot) = sched.advance(None, false).unwrap() {
				out.push((slot.index, slot.packets, slot.nulls));
			}
			out
		};
		let mut lay_ooms = 0usize;
		for fail_at in 0..24usize {
			let mut sched = Schedule::<u32>::new(Duration::from_millis(200));
			sched.set_rate(rate).unwrap();
			sched.lead(tables());
			sched.complete(7);
			sched.push(media()).unwrap();
			let (res, fired) = try_refusing(Refuse::After(fail_at), || sched.advance(None, false));
			if !fired {
				assert!(res.is_ok());
				break;
			}
			assert!(
				matches!(res, Err(schedule::Error::OutOfMemory)),
				"advance padded={padded} fail_at={fail_at}"
			);
			lay_ooms += 1;
			// Once OOM occurs, schedule stays failed until cleared, then produces identical slots.
			assert!(matches!(sched.advance(None, false), Err(schedule::Error::OutOfMemory)));
			sched.clear();
			sched.set_rate(rate).unwrap();
			sched.lead(tables());
			sched.complete(7);
			sched.push(media()).unwrap();
			let mut recovered = Vec::new();
			while let Some(slot) = sched.advance(None, false).unwrap() {
				recovered.push((slot.index, slot.packets, slot.nulls));
			}
			assert_eq!(
				recovered, expected,
				"recovered mismatch padded={padded} fail_at={fail_at}"
			);
		}
		assert!(
			lay_ooms >= 3,
			"expected >= 3 advance OOM points for padded={padded}, saw {lay_ooms}"
		);
	}
}

/// A refused allocation inside `Steps::revise` must never be silently swallowed or leave stale
/// pre-revision timestamps/headers on a reassigned PID: the next `judge` returns `OutOfMemory`,
/// and retrying does not compare the reassigned PID's new timestamps against the old stream.
#[test]
fn step_revise_oom_clears_history_and_reports_oom() {
	use kodecs_mpegts::packet::Listing;
	use kodecs_mpegts::step::{Routes, Steps, Verdict};

	let old_pmt = psi::Pmt {
		program_number: 1,
		pcr_pid: Some(pid(0x100)),
		program_info: Vec::new(),
		streams: vec![psi::Es {
			stream_type: 0x1b,
			pid: pid(0x101),
			descriptors: Vec::new(),
		}],
	};
	let new_pmt = psi::Pmt {
		program_number: 1,
		pcr_pid: Some(pid(0x100)),
		program_info: Vec::new(),
		streams: vec![
			psi::Es {
				stream_type: 0x1b,
				pid: pid(0x102),
				descriptors: Vec::new(),
			},
			psi::Es {
				stream_type: 0x0f,
				pid: pid(0x101),
				descriptors: Vec::new(),
			},
		],
	};
	let old_listed = Listing::table(&old_pmt);
	let new_listed = Listing::table(&new_pmt);

	let mut vid_pes = Vec::new();
	pes_packets(&mut vid_pes, &PesUnit::video(pid(0x101), 900_000), &[0xaa; 16], false).unwrap();
	let mut aud_pes = Vec::new();
	pes_packets(&mut aud_pes, &PesUnit::audio(pid(0x101), 90_000), &[0xbb; 16], false).unwrap();
	let pcr_pkt = kodecs_mpegts::write::adaptation_packet(pid(0x100), Some(270_000_000));

	let mut saw_oom = 0usize;
	for fail_at in 0..16usize {
		let now = Instant::now();
		let mut demux = Demux::new(true);
		let mut steps = Steps::default();
		let timed_old = |p: Pid| old_listed.get(&p).is_some_and(|l| !l.sections);
		let mut routes_old = Routes::new(&old_listed, &timed_old);
		routes_old.pcr_pid = Some(pid(0x100));

		demux.push(&pcr_pkt, now.into());
		demux.push(&vid_pes, now.into());
		while matches!(steps.judge(&demux, &routes_old), Ok(Verdict::Route)) {
			if demux.next().unwrap().is_none() {
				break;
			}
		}
		demux.drain();

		let ((), fired) = try_refusing(Refuse::After(fail_at), || {
			steps.revise(&old_listed, &new_listed);
		});
		if !fired {
			break;
		}
		saw_oom += 1;

		// Push an audio PES on reassigned PID 0x101 with an earlier PTS (90_000 < 900_000).
		demux.push(&aud_pes, now.into());
		let timed_new = |p: Pid| new_listed.get(&p).is_some_and(|l| !l.sections);
		let mut routes_new: Routes<'_> = Routes::new(&new_listed, &timed_new);
		routes_new.pcr_pid = Some(pid(0x100));

		// First judge surfaces the OOM from revise rather than swallowing it.
		assert!(
			matches!(steps.judge(&demux, &routes_new), Err(Error::OutOfMemory)),
			"revise OOM swallowed at fail_at={fail_at}"
		);
		// Retry routes cleanly with stale 0x101 history cleared (must not trigger a rewind Hold).
		let verdict = steps.judge(&demux, &routes_new).unwrap();
		assert_eq!(
			verdict,
			Verdict::Route,
			"stale pre-revision history survived OOM at fail_at={fail_at}"
		);
	}
	assert!(saw_oom >= 2, "expected >= 2 revise OOM points, saw {saw_oom}");
}
