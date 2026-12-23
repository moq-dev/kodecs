//! An importer over `Demux`, `Steps` and the program clock, against a source whose true clock is
//! known: however the bytes arrive, whatever is lost or sent twice, and wherever the source's
//! clock goes, it reads one timeline forward or starts another.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use kodecs_mpegts::Pid;
use kodecs_mpegts::clock::{Liveness, PCR_OFFSET, Placement, PtsUnwrap, Span};
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::descriptor::Descriptor;
use kodecs_mpegts::health::{Continuation, Totals};
use kodecs_mpegts::mux_rate::Meter;
use kodecs_mpegts::packet::{Listing, SectionReassembler, StreamType, TsPacket, VersionNumber, select};
use kodecs_mpegts::pes::{Header, Staging};
use kodecs_mpegts::psi::{Association, Es, Pat, PatUpdate, Pmt, crc_ok, encode_pat, encode_pmt};
use kodecs_mpegts::step::{Routes, Step, Steps, Verdict};
use kodecs_mpegts::write::NULL_PACKET;
use proptest::prelude::*;

use crate::wire::{PCR_HZ, PCR_WRAP, payload, pcr, pid, section, starts};

const CLOCK: u16 = 0x1ff;
const SDT: u16 = 0x11;
/// A frame of video, 40 ms of the clock.
const FRAME: u64 = PCR_HZ / 25;
/// An audio PES, 32 ms of the clock.
const AUDIO_FRAME: u64 = PCR_HZ * 32 / 1_000;
/// How long input may be held to judge a step: TR 101 290's 700 ms between a stream's timestamps,
/// and the frames either side of it.
const JUDGED: u64 = PCR_HZ;
/// The frames in which the tables come round and every stream they list is heard.
const HEARD: u64 = 6;

/// What the source does at a frame.
#[derive(Clone, Copy, Debug)]
enum Turn {
	/// Every clock steps by this many milliseconds, declared on the clock's PID or not.
	Step { by_ms: i64, flagged: bool },
	/// The PMT grows by a descriptor.
	Grow,
	/// The video takes another PID.
	Video,
	/// The clock moves between a PID of its own and the video's.
	Clock,
	/// The PMT takes another PID.
	Pmt,
	/// The audio falls silent, or speaks again, still listed.
	Mute,
}

#[derive(Clone, Copy, Debug)]
enum Fault {
	/// This many packets are lost.
	Drop(usize),
	/// The packet is sent twice.
	Repeat,
}

#[derive(Clone, Debug)]
struct Source {
	/// The first PCR.
	start: u64,
	/// Each frame's bytes, repeated.
	sizes: Vec<usize>,
	/// How many pictures a P picture is presented past those decoded after it.
	reorder: u64,
	/// Payload in each of a PES's first three packets, which may split its header.
	first: usize,
	nulls: usize,
	frames: u64,
	clocked: bool,
	turns: Vec<(u64, Turn)>,
	/// By packet, as a fraction of the stream in thousandths.
	faults: Vec<(usize, Fault)>,
	/// Chunk lengths, repeated.
	chunks: Vec<usize>,
}

/// A packet, with the truth about it.
#[derive(Clone)]
struct Sent {
	packet: TsPacket,
	/// The steps the clock took before it.
	era: usize,
	/// How long the source has run.
	ran: u64,
	/// The PCR it carries, on the clock as it ran on without wrapping.
	pcr: Option<i128>,
	/// The decode time of the PES that starts in it, likewise, in 90 kHz ticks.
	decode: Option<i128>,
}

/// A packet around as much of `body` as fits, stuffed out to its end.
fn packet(on: u16, start: bool, flagged: bool, pcr: Option<u64>, body: &mut &[u8], most: usize) -> TsPacket {
	let mut field = Vec::new();
	if flagged || pcr.is_some() {
		field.push(u8::from(flagged) << 7 | u8::from(pcr.is_some()) << 4);
	}
	if let Some(pcr) = pcr {
		let (base, extension) = (pcr / 300, pcr % 300);
		field.extend(((base << 15) | 0x7e00 | extension).to_be_bytes()[2..].iter());
	}
	let room = 184 - if field.is_empty() { 0 } else { field.len() + 1 };
	let take = room.min(body.len()).min(most);
	let stuffing = room - take;
	if stuffing > 0 && field.is_empty() && stuffing > 1 {
		field.push(0);
	}
	let mut out = vec![0x47, u8::from(start) << 6 | (on >> 8) as u8, on as u8];
	let flags = u8::from(take > 0) << 4;
	if stuffing == 0 && field.is_empty() {
		out.push(flags);
	} else {
		field.resize(183 - take, 0xff);
		out.push(flags | 0x20);
		out.push(field.len() as u8);
		out.extend(field);
	}
	out.extend(&body[..take]);
	*body = &body[take..];
	out.try_into().unwrap()
}

fn timestamp(prefix: u8, ticks: i128) -> [u8; 5] {
	let ticks = ticks.rem_euclid(1 << 33) as u64;
	[
		prefix << 4 | (ticks >> 29) as u8 & 14 | 1,
		(ticks >> 22) as u8,
		(ticks >> 14) as u8 | 1,
		(ticks >> 7) as u8,
		(ticks << 1) as u8 | 1,
	]
}

fn pes(id: u8, pts: i128, dts: Option<i128>, bytes: usize) -> Vec<u8> {
	let mut out = vec![0, 0, 1, id, 0, 0, 0x80];
	match dts {
		Some(dts) => {
			out.extend([0xc0, 10]);
			out.extend(timestamp(3, pts));
			out.extend(timestamp(1, dts));
		}
		None => {
			out.extend([0x80, 5]);
			out.extend(timestamp(2, pts));
		}
	}
	out.resize(out.len() + bytes, 0xaa);
	out
}

/// The program as its tables describe it.
struct Tables {
	pmt: u16,
	pat_version: VersionNumber,
	pmt_version: VersionNumber,
	video: u16,
	audio: u16,
	clock: u16,
	info: usize,
}

struct Mux {
	out: Vec<Sent>,
	counters: HashMap<u16, u8>,
	era: usize,
	ran: u64,
	/// The clock now, as it runs on without wrapping.
	clock: i128,
}

impl Mux {
	/// Send `body` on `on`, `first` bytes of it in each of the first three packets.
	fn send(&mut self, on: u16, mut body: &[u8], first: usize, pcr: Option<bool>, decode: Option<i128>) {
		let mut pcr = pcr;
		let mut index = 0;
		while index == 0 || !body.is_empty() {
			let start = index == 0;
			let flagged = pcr == Some(true);
			let clock = pcr.take().map(|_| self.clock);
			let raw = clock.map(|clock| clock.rem_euclid(PCR_WRAP.into()) as u64);
			let pusi = start && !body.is_empty();
			let mut packet = packet(on, pusi, flagged, raw, &mut body, if index < 3 { first } else { 184 });
			let counter = self.counters.entry(on).or_default();
			if payload(&packet).is_empty() {
				packet[3] |= counter.wrapping_sub(1) & 15;
			} else {
				packet[3] |= *counter;
				*counter = (*counter + 1) & 15;
			}
			self.out.push(Sent {
				packet,
				era: self.era,
				ran: self.ran,
				pcr: clock,
				decode: decode.filter(|_| pusi),
			});
			index += 1;
		}
	}

	fn table(&mut self, on: u16, section: &[u8]) {
		let body = [&[0], section].concat();
		self.send(on, &body, 184, None, None);
	}
}

/// Send the PAT and PMT as `tables` states them.
fn tables(mux: &mut Mux, tables: &Tables) {
	let pat = Pat {
		transport_stream_id: 1,
		programs: vec![Association {
			program_number: 1,
			pmt_pid: pid(tables.pmt),
		}],
	};
	let es = |on: u16, stream_type: StreamType| Es {
		stream_type: stream_type as u8,
		pid: pid(on),
		descriptors: Vec::new(),
	};
	let pmt = Pmt {
		program_number: 1,
		pcr_pid: Some(pid(tables.clock)),
		program_info: (0..tables.info)
			.map(|_| Descriptor {
				tag: 0x80,
				data: vec![0; 100].into(),
			})
			.collect(),
		streams: vec![
			es(tables.video, StreamType::H264),
			es(tables.audio, StreamType::Mpeg1Audio),
		],
	};
	mux.table(0, &encode_pat(&pat, tables.pat_version).unwrap());
	mux.table(tables.pmt, &encode_pmt(&pmt, tables.pmt_version).unwrap());
}

fn sent(source: &Source) -> Vec<Sent> {
	let mut mux = Mux {
		out: Vec::new(),
		counters: HashMap::new(),
		era: 0,
		ran: 0,
		clock: source.start.into(),
	};
	let mut listed = Tables {
		pmt: 0x1000,
		pat_version: VersionNumber::default(),
		pmt_version: VersionNumber::default(),
		video: 0x100,
		audio: 0x101,
		clock: if source.clocked { 0x100 } else { CLOCK },
		info: 0,
	};
	let mut turns = turns(source).into_iter().peekable();
	// What the next audio PES is presented at, in how long the source has run.
	let mut audio = 0;
	let mut mute = false;
	for frame in 0..source.frames {
		let ran = frame * FRAME;
		mux.clock += i128::from(ran - mux.ran);
		mux.ran = ran;
		let mut flag = false;
		let mut revised = false;
		while let Some((_, turn)) = turns.next_if(|&(at, _)| at <= frame) {
			match turn {
				Turn::Step { by_ms, flagged } => {
					mux.clock += i128::from(by_ms) * i128::from(PCR_HZ / 1_000);
					mux.era += 1;
					flag |= flagged;
				}
				Turn::Grow => listed.info = (listed.info + 1) % 4,
				Turn::Video => {
					let clocked = listed.clock == listed.video;
					listed.video = if listed.video == 0x100 { 0x110 } else { 0x100 };
					if clocked {
						listed.clock = listed.video;
					}
				}
				Turn::Clock => {
					listed.clock = if listed.clock == CLOCK { listed.video } else { CLOCK };
				}
				Turn::Mute => mute = !mute,
				Turn::Pmt => {
					listed.pmt ^= 1;
					listed.pat_version.increment();
				}
			}
			if !matches!(turn, Turn::Step { .. } | Turn::Mute) {
				listed.pmt_version.increment();
				revised = true;
			}
		}
		if revised || frame % 5 == 0 {
			tables(&mut mux, &listed);
		}
		if frame % 7 == 0 {
			let body = vec![frame as u8; 600];
			for number in 0..2 {
				mux.table(SDT, &section(0x42, 1, (frame / 7 % 32) as u8, number, 1, &body));
			}
		}
		let mark = Some(flag);
		if listed.clock == CLOCK {
			mux.send(CLOCK, &[], 184, mark, None);
		}
		let ticks = mux.clock.div_euclid(300) + 18_000;
		// Decode order P B B P B B: the Bs are presented as they decode, the P after them.
		let late = if frame % (source.reorder + 1) == 0 {
			source.reorder
		} else {
			0
		};
		let pts = ticks + i128::from(late + 1) * 3_600;
		let body = pes(
			0xe0,
			pts,
			Some(ticks),
			source.sizes[frame as usize % source.sizes.len()],
		);
		let mark = mark.filter(|_| listed.clock == listed.video);
		mux.send(listed.video, &body, source.first, mark, Some(ticks));
		while audio < ran + FRAME {
			let pts = (mux.clock + i128::from(audio) - i128::from(ran)).div_euclid(300) + 9_000;
			if !mute {
				mux.send(listed.audio, &pes(0xc0, pts, None, 200), source.first, None, Some(pts));
			}
			audio += AUDIO_FRAME;
		}
		for _ in 0..source.nulls {
			let (era, ran) = (mux.era, mux.ran);
			mux.out.push(Sent {
				packet: NULL_PACKET,
				era,
				ran,
				pcr: None,
				decode: None,
			});
		}
	}
	let steps = self::turns(source).into_iter();
	let steps = steps
		.filter(|(_, turn)| matches!(turn, Turn::Step { .. }))
		.map(|(at, _)| at * FRAME);
	damage(mux.out, &source.faults, &steps.collect::<Vec<_>>())
}

/// `sent` as it arrives past `faults`, which spare what each of `steps` is judged against.
fn damage(sent: Vec<Sent>, faults: &[(usize, Fault)], steps: &[u64]) -> Vec<Sent> {
	let mut copies = vec![1; sent.len()];
	for &(at, fault) in faults {
		let at = sent.len() * at / 1_000;
		match fault {
			Fault::Drop(count) => copies[at..].iter_mut().take(count).for_each(|copies| *copies = 0),
			Fault::Repeat => copies[at] *= 2,
		}
	}
	for (sent, copies) in sent.iter().zip(&mut copies) {
		if steps
			.iter()
			.any(|&step| (step - HEARD * FRAME..step).contains(&sent.ran))
		{
			*copies = 1;
		}
	}
	// The counter runs round in 16: no reader can tell a loss of as many on a PID, or of 15 before
	// a packet like the last one received, so lose one more.
	let mut chains: HashMap<Pid, (usize, TsPacket)> = HashMap::new();
	for (sent, copies) in sent.iter().zip(&mut copies) {
		if payload(&sent.packet).is_empty() {
			continue;
		}
		// A copy may restate the PCR.
		let mut packet = sent.packet;
		if sent.pcr.is_some() {
			packet[6..12].fill(0);
		}
		let (lost, last) = chains.entry(Pid::of(&sent.packet)).or_insert((0, NULL_PACKET));
		if *lost > 0 && (lost.is_multiple_of(16) || packet == *last) {
			*copies = 0;
		}
		if *copies == 0 {
			*lost += 1;
		} else {
			(*lost, *last) = (0, packet);
		}
	}
	// ISO 13818-1 2.4.3.3 lets a packet be sent twice, no more.
	let arrives = sent.into_iter().zip(copies);
	arrives.flat_map(|(sent, copies)| vec![sent; copies.min(2)]).collect()
}

/// A timeline: which identity the reader is on, and which timebase or route within it.
type Line = (usize, u64);

#[derive(Clone, Debug, PartialEq)]
enum Read {
	Packet(Continuation),
	Pcr {
		line: Line,
		/// The clock where this PCR sits.
		ticks: u64,
		/// The program's running time.
		now: Option<u64>,
	},
	Decode {
		on: Pid,
		line: Line,
		/// Where the PES starts.
		from: u64,
		ticks: i64,
	},
	/// A PES starting here was placed at `ticks`.
	Placed {
		line: Line,
		ticks: u64,
	},
	Section(Bytes),
	Table(Pmt),
	Restart(Step),
	Rate(Option<u64>),
	Errors(Totals),
}

/// An importer of the one program.
struct Program {
	demux: Demux,
	steps: Steps,
	pmt: Option<(Pid, SectionReassembler)>,
	listed: HashMap<Pid, Listing>,
	clock: Option<Pid>,
	liveness: Liveness,
	placement: Placement,
	meter: Meter,
	/// The PES headers begun, and where.
	headers: HashMap<Pid, (u64, Header)>,
	/// Each route's timestamps, and which route on its PID it is.
	routes: HashMap<Pid, (u64, PtsUnwrap)>,
	routed: u64,
	/// PES starts not yet placed, by input offset.
	spans: Vec<(u64, Span)>,
	staging: Arc<Staging>,
}

struct Reader {
	program: Program,
	/// Identities before this one.
	identity: usize,
	/// The input offset this identity starts at, and the bytes pushed so far.
	base: u64,
	pushed: u64,
	/// What was read, by the input offset it was read at.
	reads: Vec<(u64, Read)>,
	holding: bool,
}

impl Program {
	fn new() -> Self {
		Self {
			demux: Demux::new(true),
			steps: Steps::default(),
			pmt: None,
			listed: HashMap::new(),
			clock: None,
			liveness: Liveness::default(),
			placement: Placement::default(),
			meter: Meter::default(),
			headers: HashMap::new(),
			routes: HashMap::new(),
			routed: 0,
			spans: Vec::new(),
			staging: Arc::default(),
		}
	}

	/// End the timebase. Returns the PES it placed or could not.
	fn settle(&mut self) -> Vec<(u64, Span)> {
		for (_, span) in &mut self.spans {
			span.settle(&self.placement);
		}
		self.placement.reset();
		std::mem::take(&mut self.spans)
	}

	/// Follow a PMT.
	fn describe(&mut self, pmt: &Pmt) -> Vec<(u64, Span)> {
		let listed = Listing::table(pmt);
		self.steps.revise(&self.listed, &listed, pmt.pcr_pid);
		let old = std::mem::replace(&mut self.listed, listed);
		for (pid, listing) in &old {
			if self.listed.get(pid) != Some(listing) {
				self.headers.remove(pid);
				self.routes.remove(pid);
				self.demux.restart(*pid);
			}
		}
		if self.clock == pmt.pcr_pid {
			return Vec::new();
		}
		self.clock = pmt.pcr_pid;
		self.liveness.discontinuity();
		self.meter.discontinuity();
		self.settle()
	}
}

impl Reader {
	fn read(&mut self, at: u64, read: Read) {
		self.reads.push((self.base + at, read));
	}

	fn place(&mut self, spans: Vec<(u64, Span)>) {
		for (at, span) in spans {
			if let Some(ticks) = span.ticks() {
				let line = (self.identity, span.generation());
				self.read(at, Read::Placed { line, ticks });
			}
		}
	}

	fn push(&mut self, chunk: &[u8]) {
		self.pushed += chunk.len() as u64;
		self.program.demux.push(chunk, Instant::now().into());
		self.route();
	}

	fn route(&mut self) {
		self.holding = false;
		loop {
			let program = &mut self.program;
			let listed = &program.listed;
			let timed = |pid: Pid| listed.contains_key(&pid);
			let mut routes = Routes::new(listed, &timed);
			routes.pcr_pid = program.clock;
			routes.now = program.liveness.now();
			routes.pmt = program.pmt.as_ref();
			match program.steps.judge(&program.demux, &routes) {
				Verdict::Route => {}
				Verdict::Hold => {
					self.holding = true;
					break;
				}
				Verdict::Restart(step) => {
					self.restart(step);
					continue;
				}
			}
			if !self.next() {
				break;
			}
		}
		self.program.demux.drain();
	}

	/// Read on from the step as another source.
	fn restart(&mut self, step: Step) {
		self.end();
		let rest = self.program.demux.remainder();
		self.program = Program::new();
		self.identity += 1;
		self.base = self.pushed - rest.iter().map(|(bytes, _)| bytes.len() as u64).sum::<u64>();
		self.read(0, Read::Restart(step));
		for (bytes, arrival) in rest {
			self.program.demux.push(&bytes, arrival);
		}
	}

	/// Route one packet. Returns whether there was one.
	fn next(&mut self) -> bool {
		let program = &mut self.program;
		let Some(packet) = program.demux.next() else {
			return false;
		};
		let (at, on, count, continuation) = (packet.offset, packet.pid, packet.count, packet.continuation);
		let pkt = *packet.pkt;
		let sections = packet.sections.to_vec();
		if let Some(PatUpdate::Changed(pat)) = packet.pat {
			let (entry, _) = select(None, &pat).unwrap().expect("the PAT lists a program");
			if program.pmt.as_ref().is_none_or(|(pid, _)| *pid != entry.pmt_pid) {
				program.pmt = Some((entry.pmt_pid, SectionReassembler::default()));
			}
		}
		self.read(at, Read::Packet(continuation));
		for section in sections {
			self.read(at, Read::Section(section));
		}
		if continuation == Continuation::Duplicate {
			return true;
		}
		if self.program.clock == Some(on) {
			self.clock(at, count, &pkt);
		}
		self.payload(at, on, continuation, &pkt);
		self.describe(at, on, continuation, &pkt);
		true
	}

	fn clock(&mut self, at: u64, count: u64, pkt: &TsPacket) {
		let program = &mut self.program;
		if kodecs_mpegts::packet::discontinuity_indicator(pkt) {
			program.liveness.discontinuity();
			program.meter.discontinuity();
			let spans = program.settle();
			self.place(spans);
		}
		let Some(raw) = pcr(pkt) else {
			return;
		};
		if self.program.placement.rewinds(raw) {
			let spans = self.program.settle();
			self.place(spans);
		}
		let program = &mut self.program;
		let sample = program.placement.pcr(raw, at + PCR_OFFSET);
		let generation = program.placement.generation();
		for (_, span) in &mut program.spans {
			span.bracket(generation, sample);
		}
		program.liveness.pcr(raw);
		let rate = program.meter.pcr(raw, count).then(|| program.meter.published());
		let (now, spans) = (program.liveness.now(), std::mem::take(&mut program.spans));
		self.place(spans);
		let line = (self.identity, generation);
		let ticks = sample.ticks;
		self.read(at, Read::Pcr { line, ticks, now });
		if let Some(rate) = rate {
			self.read(at, Read::Rate(rate));
		}
	}

	fn payload(&mut self, at: u64, on: Pid, continuation: Continuation, pkt: &TsPacket) {
		let program = &mut self.program;
		let body = payload(pkt);
		if !program.listed.contains_key(&on) || body.is_empty() {
			return;
		}
		if continuation != Continuation::Contiguous {
			program.headers.remove(&on);
		}
		if starts(pkt) {
			let byte = at + (pkt.len() - body.len()) as u64;
			let span = program.placement.span(byte);
			program.spans.extend(span.map(|span| (byte, span)));
			program
				.headers
				.insert(on, (at, Header::new(program.staging.clone(), span)));
		}
		let Some((from, header)) = program.headers.get_mut(&on) else {
			return;
		};
		let Some(start) = header.push(body).expect("a PES header") else {
			return;
		};
		let raw = start.dts.or(start.pts).expect("a timestamp");
		let from = self.base + *from;
		program.headers.remove(&on);
		let routed = &mut program.routed;
		let (route, pts) = program.routes.entry(on).or_insert_with(|| {
			*routed += 1;
			(*routed, PtsUnwrap::default())
		});
		let (line, ticks) = ((self.identity, *route), pts.unwrap(raw));
		self.read(at, Read::Decode { on, line, from, ticks });
	}

	fn describe(&mut self, at: u64, on: Pid, continuation: Continuation, pkt: &TsPacket) {
		let program = &mut self.program;
		let Some((_, reader)) = program.pmt.as_mut().filter(|(pid, _)| *pid == on) else {
			return;
		};
		let mut sections = Vec::new();
		reader.push(pkt, continuation, &mut sections);
		for section in sections {
			assert!(crc_ok(&section), "a PMT was joined across a loss");
			let pmt = Pmt::parse(&section).expect("a PMT");
			let spans = self.program.describe(&pmt);
			self.place(spans);
			self.read(at, Read::Table(pmt));
		}
	}

	/// This identity's input ended.
	fn end(&mut self) {
		let spans = self.program.settle();
		self.place(spans);
		let totals = self.program.demux.errors().totals();
		self.read(0, Read::Errors(totals));
	}

	/// No input follows.
	fn finish(&mut self) {
		// A step the input ended on routes as read, on whatever clock it is.
		while self.program.steps.settle() {
			self.identity += 1;
			self.route();
		}
		self.program.demux.finish();
		self.end();
	}
}

/// Read `bytes` in `chunks`, holding no more than `hold` ticks of the source to judge a step.
fn read(sent: &[Sent], bytes: &[u8], chunks: &[usize], hold: u64) -> Vec<(u64, Read)> {
	let mut reader = Reader {
		program: Program::new(),
		identity: 0,
		base: 0,
		pushed: 0,
		reads: Vec::new(),
		holding: false,
	};
	let mut rest = bytes;
	for &length in chunks.iter().cycle() {
		let (chunk, after) = rest.split_at(length.min(rest.len()));
		reader.push(chunk);
		rest = after;
		let held = reader.program.demux.held();
		if reader.holding {
			let last = (reader.pushed as usize / 188).min(sent.len() - 1);
			let first = (reader.pushed as usize - held) / 188;
			let took = sent[last].ran - sent[first].ran;
			assert!(took <= hold, "held {held} bytes, {took} ticks of the source");
		} else {
			assert!(held <= 188, "held {held} bytes with nothing to judge");
		}
		if rest.is_empty() {
			break;
		}
	}
	reader.finish();
	reader.reads
}

/// Each reading on a timeline follows the one before it, by exactly as much as the source ran
/// where its clock took no step between.
fn follows<K: std::hash::Hash + Eq + std::fmt::Debug>(
	last: &mut HashMap<K, (usize, i128, i128)>,
	line: K,
	era: usize,
	ticks: i128,
	truth: i128,
) {
	let name = format!("{line:?}");
	if let Some((before, last, was)) = last.insert(line, (era, ticks, truth)) {
		assert!(ticks >= last, "{name} went back from {last} to {ticks}");
		if before == era {
			assert_eq!(ticks - last, truth - was, "{name} drifted from the source");
		}
	}
}

fn check(source: &Source) {
	let sent = sent(source);
	let bytes: Vec<u8> = sent.iter().flat_map(|sent| sent.packet).collect();
	let turns = turns(source);
	// A clock that moves meanwhile starts the wait for the streams afresh.
	let moves = turns
		.iter()
		.filter(|(_, turn)| matches!(turn, Turn::Clock | Turn::Video));
	let hold = JUDGED * (1 + moves.count() as u64);
	let whole = read(&sent, &bytes, &[bytes.len()], hold);
	let chunked = read(&sent, &bytes, &source.chunks, hold);
	for (whole, chunked) in whole.iter().zip(&chunked) {
		assert_eq!(whole, chunked, "chunks read otherwise");
	}
	assert_eq!(whole.len(), chunked.len());

	let truth = |at: u64| &sent[at as usize / 188];
	let (mut clocks, mut running, mut decodes) = (HashMap::new(), HashMap::new(), HashMap::new());
	let mut placed: HashMap<Line, Vec<(u64, u64)>> = HashMap::new();
	let mut restarts = Vec::new();
	let (mut sections, mut errors) = (0, 0);
	for (at, read) in &whole {
		match read {
			Read::Pcr { line, ticks, now } => {
				let sent = truth(*at);
				let clock = sent.pcr.expect("a PCR");
				follows(&mut clocks, *line, sent.era, (*ticks).into(), clock);
				follows(
					&mut running,
					*line,
					sent.era,
					now.expect("a running clock").into(),
					clock,
				);
				placed.entry(*line).or_default().push((*at + PCR_OFFSET, *ticks));
			}
			Read::Decode { on, line, from, ticks } => {
				let sent = truth(*from);
				let decode = sent.decode.expect("a PES start");
				follows(&mut decodes, (*on, *line), sent.era, (*ticks).into(), decode);
			}
			Read::Placed { line, ticks } => placed.entry(*line).or_default().push((*at, *ticks)),
			Read::Section(section) => {
				assert!(crc_ok(section), "a section was joined across a loss");
				sections += 1;
			}
			Read::Errors(totals) => errors += totals.continuity_count_error,
			Read::Restart(step) => restarts.push((*at, *step)),
			Read::Packet(_) | Read::Table(_) | Read::Rate(_) => {}
		}
	}
	// The PCRs of a timebase and what they place tell one clock across the input.
	for (line, mut ticks) in placed {
		ticks.sort_unstable();
		assert!(
			ticks.is_sorted_by_key(|&(_, ticks)| ticks),
			"{line:?} places out of order"
		);
	}

	// Each new identity starts where the clock stepped, and nowhere else.
	let mut era = 0;
	for &(at, _) in &restarts {
		let next = truth(at).era;
		assert!(next > era, "restarted at {at} without a step");
		era = next;
	}
	let steps: Vec<(u64, i64, bool)> = turns
		.iter()
		.filter_map(|&(at, turn)| match turn {
			Turn::Step { by_ms, flagged } => Some((at, by_ms, flagged)),
			_ => None,
		})
		.collect();
	if !source.faults.is_empty() {
		return;
	}
	if steps.is_empty() {
		assert_eq!(sections, 2 * source.frames.div_ceil(7));
		assert_eq!(errors, 0);
	}
	// A lone step is told for what it is, given undisturbed time to judge it.
	if let &[(at, by_ms, flagged)] = &steps[..]
		&& at + JUDGED / FRAME < source.frames
		&& !turns
			.iter()
			.any(|&(turn, _)| (at + 1..=at + JUDGED / FRAME).contains(&turn))
	{
		let told = restarts.first().map(|&(_, step)| step);
		let by = Duration::from_millis(by_ms.unsigned_abs());
		let near = |told: Duration| told.abs_diff(by) <= Duration::from_millis(100);
		match told {
			Some(Step::Rewind { by, flagged: told }) => assert!(by_ms < 0 && told == flagged && near(by), "{told:?}"),
			Some(Step::Leap { by }) => assert!(by_ms > 10_000 && !flagged && near(by), "{told:?}"),
			None => assert!(by_ms > 0 && (flagged || by_ms < 10_000), "missed a step of {by_ms} ms"),
			_ => panic!("{told:?}"),
		}
	}
}

/// The turns taken, in order. A step is judged by each stream's last timestamp before it, so it
/// waits for each to have one and for the step before it to be judged.
fn turns(source: &Source) -> Vec<(u64, Turn)> {
	let mut turns = source.turns.clone();
	turns.sort_by_key(|&(at, _)| at);
	let mut ready = HEARD;
	turns.retain(|&(at, turn)| {
		let step = matches!(turn, Turn::Step { .. });
		let taken = at < source.frames && (!step || at >= ready);
		if taken {
			ready = ready.max(match turn {
				Turn::Step { .. } => at + JUDGED / FRAME + 1,
				// Unless what it takes to hear the video there may be lost, it steps from its last PID.
				Turn::Video | Turn::Mute if !source.faults.is_empty() => at + HEARD,
				_ => 0,
			});
		}
		taken
	});
	turns
}

fn turn() -> impl Strategy<Value = Turn> {
	// Clear of the 10 s that part a leap from elapsed time, and of half the wrap.
	let by_ms = prop_oneof![
		1_000..9_000i64,
		11_000..30_000i64,
		30_000..40_000_000i64,
		-40_000_000..-1_000i64
	];
	prop_oneof![
		4 => (by_ms, any::<bool>()).prop_map(|(by_ms, flagged)| Turn::Step { by_ms, flagged }),
		1 => Just(Turn::Grow),
		1 => Just(Turn::Video),
		1 => Just(Turn::Clock),
		1 => Just(Turn::Pmt),
		1 => Just(Turn::Mute),
	]
}

/// Turns, often at once or on each other's heels.
fn turned() -> impl Strategy<Value = Vec<(u64, Turn)>> {
	let after = prop_oneof![2 => Just(0), 1 => 1..18u64, 1 => 18..40u64];
	(0..40u64, prop::collection::vec((after, turn()), 0..4)).prop_map(|(first, turns)| {
		let turns = turns.into_iter().scan(first, |at, (after, turn)| {
			*at += after;
			Some((*at, turn))
		});
		turns.collect()
	})
}

fn source() -> impl Strategy<Value = Source> {
	(
		// Across the wrap within the first second, or anywhere.
		prop_oneof![PCR_WRAP - 2 * PCR_HZ..PCR_WRAP, 0..PCR_WRAP],
		prop::collection::vec(1..3_000usize, 1..6),
		0..3u64,
		// A header split anywhere, or none.
		prop_oneof![1..30usize, Just(184)],
		0..4usize,
		10..75u64,
		any::<bool>(),
		turned(),
		prop_oneof![
			Just(Vec::new()),
			prop::collection::vec(
				(
					0..1_000usize,
					prop_oneof![(1..15usize).prop_map(Fault::Drop), Just(Fault::Repeat)]
				),
				1..8
			),
		],
		prop::collection::vec(prop_oneof![1..400usize, 400..20_000usize], 1..8),
	)
		.prop_map(
			|(start, sizes, reorder, first, nulls, frames, clocked, turns, faults, chunks)| Source {
				start,
				sizes,
				reorder,
				first,
				nulls,
				frames,
				clocked,
				turns,
				faults,
				chunks,
			},
		)
}

proptest! {
	/// Any chunking reads alike, and each timeline read runs forward with the source's clock.
	#[test]
	fn a_reader_keeps_the_sources_clock(source in source()) {
		check(&source);
	}
}
