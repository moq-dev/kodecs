//! `Schedule` against the receiver its output is for: whatever program goes in, the packets out
//! keep every buffer of the T-STD, every byte, the clock, the counters and the table cadence.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use kodecs_mpegts::Pid;
use kodecs_mpegts::descriptor::Descriptor;
use kodecs_mpegts::health::Multiplex;
use kodecs_mpegts::packet::{SectionReassembler, StreamType, TsPacket, VersionNumber};
use kodecs_mpegts::psi::{Association, Es, Pat, Pmt, encode_pat, encode_pmt};
use kodecs_mpegts::schedule::{Buffer, Error, Frame, PACKET, Psi, Schedule, Si, Tables, Timing, Unit, ahead, slot};
use kodecs_mpegts::write::{
	NULL_PACKET, PCR_INTERVAL, PesUnit, adaptation_packet, number, pes_packets, section_packets,
};
use proptest::prelude::*;

use crate::receiver::{self, Removal, Sent};
use crate::wire::{PCR_HZ, PCR_WRAP, packets, payload, pcr, pid, section, starts};

const PMT: u16 = 0x1000;
const CLOCK: u16 = 0x1ff;
const VIDEO: u16 = 0x100;
/// The first audio PID; each stream takes the next.
const AUDIO: u16 = 0x110;
/// A remote sender's stream.
const REMOTE: u16 = 0x120;
const SDT: u16 = 0x11;
/// The longest each PAT and PMT may be apart (TR 101 290 1.3.a and 1.5.a).
const TABLE_LIMIT: f64 = 0.5;
/// The longest PCRs may be apart (TR 101 290 2.3.a).
const PCR_LIMIT: f64 = 0.1;
/// Media further apart than this on the wire, four slots, has paused.
const LULL: f64 = 0.1;
/// How far a PCR may be from its byte's position (TR 101 290 2.4).
const PCR_ACCURACY: f64 = 500e-9;

#[derive(Clone, Debug)]
struct Video {
	fps: u32,
	/// The rate its level declares, which its pictures stay within.
	bits: u64,
	/// Whether MB feeds EB at a rate of its own.
	leak: bool,
	/// The decoder buffer, in milliseconds at `bits`.
	buffer_ms: u64,
	/// Relative picture sizes, repeated.
	sizes: Vec<u32>,
}

#[derive(Clone, Debug)]
struct Audio {
	/// Samples a frame at 48 kHz.
	samples: u64,
	bytes: usize,
	/// Frames packed in a PES.
	pack: usize,
	/// Whether each PES is placed, that many milliseconds ahead of its decode time.
	placed: Option<u64>,
	/// How far ahead its buffer lets it go.
	reach_ms: u64,
	/// Joins part-way, in a PMT revision of its own.
	joins: bool,
}

/// A remote sender's stream, placed where and decoding when it says, however little sense that makes.
#[derive(Clone, Debug)]
struct Remote {
	/// Its stream type, and the seconds a receiver may hold it for (H.222.0 (08/2023) 2.4.2.7).
	kind: (u8, u64),
	/// How often it sends a unit, and of how many packets.
	every_ms: u64,
	packets: usize,
	/// The rate its transport buffer empties at.
	rx: u64,
	/// The size of its decoder buffer.
	buffer: Option<usize>,
	/// Whether the multiplex rate leaves room for all its transport buffer passes, beside the rest.
	spare: bool,
	/// How many milliseconds behind its turn each unit is placed, or ahead of it, and ahead of its
	/// decode time, repeated.
	units: Vec<(i64, u64)>,
}

impl Remote {
	/// The rate of its units, in bits per second.
	fn load(&self) -> u64 {
		self.packets as u64 * 1_504_000 / self.every_ms
	}

	/// Whether nothing on its PID ever holds a unit up: each goes out on its turn, faster than they
	/// come.
	fn modest(&self) -> bool {
		self.buffer.is_none() && self.load() <= self.rx / 2 && self.units.iter().all(|&(behind, _)| behind >= 0)
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock {
	Video,
	Audio,
	Alone,
	Pmt,
}

/// What changes part-way through, at a fraction of the program.
#[derive(Clone, Debug)]
enum Change {
	/// The PMT grows by this many descriptor bytes.
	Grow(usize),
	/// The clock moves.
	Clock(Clock),
	/// The tables carry a multiplex rate this many percent of the first.
	Rate(u64),
	/// The rate is raised at once to this many percent of the first.
	Raise(u64),
	/// The SDT's next version, of this many bytes.
	Sdt(usize),
}

#[derive(Clone, Debug)]
struct Program {
	/// Where the media start, in milliseconds, so the PCR may wrap within.
	start_ms: u64,
	length_ms: u64,
	window_ms: u64,
	/// The multiplex rate, as a percentage of what the units need at the least.
	rate: Option<u64>,
	video: Video,
	audio: Vec<Audio>,
	remote: Option<Remote>,
	clock: Clock,
	/// How often the media lead the program tables.
	tables_ms: u64,
	/// The SDT's body bytes and its repetition limit.
	sdt: Option<(usize, u64)>,
	changes: Vec<(u8, Change)>,
	/// A silence of this many milliseconds, half way.
	gap_ms: Option<u64>,
	/// Whether the units are pushed in the order they decode, so one released sooner may follow, or
	/// in the order they are released.
	decode_order: bool,
}

impl Program {
	/// Whether the rate leaves room for everything, so no deadline may be missed. A clock on the
	/// PMT's PID takes most of what Bsys passes, and two large copies more than it holds, so the
	/// tables may not fit at any rate. Nor may what a remote sender floods it with, unless there is
	/// room for all its own buffers pass.
	fn roomy(&self) -> bool {
		let system = |clock: Clock| clock == Clock::Pmt;
		let fills = |(_, change): &(u8, Change)| match change {
			Change::Clock(clock) => system(*clock),
			Change::Grow(bytes) => *bytes > 250,
			_ => false,
		};
		self.rate.is_some_and(|percent| percent >= 100)
			&& !system(self.clock)
			&& self.remote.as_ref().is_none_or(|remote| remote.spare)
			&& !self.changes.iter().any(fills)
	}
}

/// One unit to push, with what the wire must then carry.
struct Push {
	pid: u16,
	timing: Timing,
	placed: Option<Duration>,
	packets: Vec<u8>,
	frames: Vec<Frame>,
	keyframe: bool,
	/// Its media time.
	at: Duration,
	/// When the slot laid before it was pushed closed.
	pushed: Duration,
	/// The first slot it may go out in.
	release: u128,
	/// The first slot it or any unit after it may go out in.
	known: u128,
}

const fn ms(ms: u64) -> Duration {
	Duration::from_millis(ms)
}

/// Each PID's buffers.
fn buffers(program: &Program) -> BTreeMap<u16, Buffer> {
	let video = &program.video;
	let size = (video.bits * video.buffer_ms / 8_000) as usize;
	let mut out = BTreeMap::new();
	let buffer = Buffer::new(video.bits * 6 / 5).with_decoder(size, ms(video.buffer_ms));
	out.insert(
		VIDEO,
		if video.leak {
			buffer.with_leak(video.bits)
		} else {
			buffer
		},
	);
	for (pid, audio) in (AUDIO..).zip(&program.audio) {
		out.insert(pid, Buffer::new(2_000_000).with_decoder(3_584, ms(audio.reach_ms)));
	}
	if let Some(remote) = &program.remote {
		let buffer = Buffer::new(remote.rx);
		out.insert(
			REMOTE,
			remote.buffer.map_or(buffer, |size| buffer.with_decoder(size, ms(500))),
		);
	}
	if program.sdt.is_some() {
		out.insert(SDT, Buffer::SYSTEM);
	}
	out
}

/// The program's units on `origin`'s timeline, in the order they are released.
fn pushes(program: &Program, origin: Duration, buffers: &BTreeMap<u16, Buffer>) -> Vec<Push> {
	let start = origin + ms(program.start_ms);
	let window = slot(ms(program.window_ms));
	let silent = |at: Duration| {
		let from = ms(program.length_ms / 2);
		program.gap_ms.is_some_and(|gap| (from..from + ms(gap)).contains(&at))
	};
	let mut out = Vec::new();
	let mut push = |pid: u16, at: Duration, placed: Option<u64>, frames: Vec<Frame>, keyframe: bool, body: &[u8]| {
		let buffer = &buffers[&pid];
		let decode = start + at;
		let by = decode - buffer.drain();
		let mut packets = Vec::new();
		let ticks = (decode.as_nanos() * 9 / 100_000) as u64;
		let unit = if pid == VIDEO {
			PesUnit::video(Pid::new(pid).unwrap(), ticks)
		} else {
			PesUnit::audio(Pid::new(pid).unwrap(), ticks)
		};
		let mut unit = unit;
		unit.keyframe = keyframe;
		pes_packets(&mut packets, &unit, body, false).unwrap();
		let placed = placed.map(|ahead| decode - ms(ahead));
		out.push(Push {
			pid,
			timing: Timing { by, decode },
			placed,
			packets,
			frames,
			keyframe,
			at,
			pushed: Duration::ZERO,
			known: 0,
			release: slot(placed.unwrap_or(by)).saturating_sub(match placed {
				Some(_) => 0,
				None => ahead(Some(buffer), window),
			}),
		});
	};

	// Pictures as large as asked, within what the channel to the decoder carries in time.
	let video = &program.video;
	let buffer = &buffers[&VIDEO];
	let size = buffer.size.unwrap();
	let interval = Duration::from_secs(1) / video.fps;
	// Three quarters of the level's rate, less the clock where that rides along.
	let rate = (video.bits * 3 / 4 - 100_000) as f64 / 8.0;
	let mean = rate * interval.as_secs_f64() * video.sizes.len() as f64 / f64::from(video.sizes.iter().sum::<u32>());
	let mut free = 0.0f64;
	let mut held: Vec<(f64, usize)> = Vec::new();
	for index in 0.. {
		let at = interval * index;
		if at >= ms(program.length_ms) {
			break;
		}
		if silent(at) {
			continue;
		}
		let decode = (start + at).as_secs_f64();
		let by = start + at - buffer.drain();
		let opens = PCR_INTERVAL.as_secs_f64() * (slot(by) - ahead(Some(buffer), window)) as f64 - 0.025;
		let from = free.max(opens);
		held.retain(|&(decode, _)| decode > from);
		let room = (size * 3 / 4).saturating_sub(held.iter().map(|(_, bytes)| bytes).sum());
		let fits = ((by.as_secs_f64() - from) * rate).max(0.0) as usize;
		let want = (mean * f64::from(video.sizes[index as usize % video.sizes.len()])) as usize;
		// Whole packets, so stuffing and headers count.
		let packets = want.min(fits).min(room) / 188;
		let bytes = (packets * 184).saturating_sub(19).max(1);
		free = from + ((packets.max(1)) * 188) as f64 / rate;
		held.push((decode, packets.max(1) * 188));
		let body: Vec<u8> = (0..bytes).map(|byte| (byte as u32 ^ index) as u8).collect();
		push(
			VIDEO,
			at,
			None,
			Vec::new(),
			(index as usize).is_multiple_of(video.sizes.len()),
			&body,
		);
	}

	for (pid, audio) in (AUDIO..).zip(&program.audio) {
		let frame = Duration::from_nanos(audio.samples * 1_000_000_000 / 48_000);
		// A joining stream starts a third of the way in.
		let first = if audio.joins { program.length_ms / 3 } else { 0 };
		for index in 0.. {
			let at = ms(first) + frame * index * audio.pack as u32;
			if at >= ms(program.length_ms) {
				break;
			}
			if silent(at) {
				continue;
			}
			let frames = (0..audio.pack as u32)
				.map(|k| Frame {
					decode: start + at + frame * k,
					bytes: audio.bytes,
				})
				.collect();
			let body = vec![index as u8; audio.bytes * audio.pack];
			push(pid, at, audio.placed, frames, false, &body);
		}
	}
	if let Some(remote) = &program.remote {
		let every = ms(remote.every_ms);
		for (index, &(behind, ahead)) in (0..).zip(remote.units.iter().cycle()) {
			let at = every * index;
			if at >= ms(program.length_ms) {
				break;
			}
			if silent(at) {
				continue;
			}
			let mut packets = Vec::new();
			let body = vec![index as u8; remote.packets * 184 - 14];
			pes_packets(&mut packets, &PesUnit::audio(pid(REMOTE), 0), &body, false).unwrap();
			// Late enough that the tables ahead of it open no slot before the timeline's zero.
			let turn = start + at;
			let placed = match behind {
				0.. => turn.saturating_sub(ms(behind.unsigned_abs())),
				_ => turn + ms(behind.unsigned_abs()),
			};
			let placed = placed.max(PCR_INTERVAL * 4 + ms(program.window_ms));
			let decode = placed + ms(ahead);
			out.push(Push {
				pid: REMOTE,
				timing: Timing { by: decode, decode },
				placed: Some(placed),
				packets,
				frames: Vec::new(),
				keyframe: false,
				at,
				pushed: Duration::ZERO,
				known: 0,
				release: slot(start + at),
			});
		}
	}
	out.sort_by_key(|push| match program.decode_order {
		true => (0, push.timing.decode),
		false => (push.release, push.timing.by),
	});
	// What is still to come settles the slots before the soonest any of it may go out.
	let mut known = u128::MAX;
	for push in out.iter_mut().rev() {
		known = known.min(push.release);
		push.known = known;
	}
	out
}

/// The least rate that carries `pushes` but a remote sender's in time: what is released from any slot
/// on and due by any time, over the time between them.
fn needed(pushes: &[Push]) -> u64 {
	let mut due: Vec<&Push> = pushes.iter().filter(|push| push.pid != REMOTE).collect();
	due.sort_by_key(|push| push.timing.by);
	let mut rate = 0.0f64;
	let mut release = u128::MAX;
	for from in pushes {
		if from.release == release {
			continue;
		}
		release = from.release;
		let opens = PCR_INTERVAL.as_secs_f64() * (release as f64 - 1.0);
		let mut bytes = 0;
		for push in due.iter().filter(|push| push.release >= release) {
			bytes += push.packets.len();
			// A placed unit is not due, but its share of the multiplex still is by when it decodes.
			let span = push.timing.by.as_secs_f64() - opens;
			if push.placed.is_none() || span > 0.05 {
				rate = rate.max(bytes as f64 * 8.0 / span);
			}
		}
	}
	rate as u64
}

/// The tables as they stand.
struct Stated {
	pmt: Pmt,
	version: u8,
	clock: Clock,
	sdt: u8,
}

impl Stated {
	fn packets(&self) -> Vec<u8> {
		let version = VersionNumber::from_u8(self.version).unwrap();
		let pat = Pat {
			transport_stream_id: 1,
			programs: vec![Association {
				program_number: 1,
				pmt_pid: pid(PMT),
			}],
		};
		let mut out = Vec::new();
		let pat = encode_pat(&pat, VersionNumber::default()).unwrap();
		section_packets(&mut out, Pid::PAT, &pat, false).unwrap();
		section_packets(&mut out, pid(PMT), &encode_pmt(&self.pmt, version).unwrap(), false).unwrap();
		out
	}
}

fn clock_pid(clock: Clock, audio: bool) -> u16 {
	match clock {
		Clock::Video => VIDEO,
		Clock::Audio if audio => AUDIO,
		Clock::Audio | Clock::Alone => CLOCK,
		Clock::Pmt => PMT,
	}
}

fn sdt_packets(bytes: usize, version: u8) -> Vec<u8> {
	let mut out = Vec::new();
	let section = section(0x42, 1, version, 0, 0, &vec![version; bytes]);
	section_packets(&mut out, pid(SDT), &section, false).unwrap();
	out
}

/// What went out in a slot.
struct Laid {
	index: u128,
	rate: Option<u64>,
	/// The PCR that opens it, unwrapped onto the schedule's timeline.
	pcr: u128,
	discontinuity: bool,
	packets: Vec<TsPacket>,
	clock: Pid,
}

/// Everything pushed and everything laid.
struct Run {
	laid: Vec<Laid>,
	/// The units taken before an error, if any, ended the output.
	pushed: Vec<Push>,
	/// Where in each PID's payload each unit completed.
	completed: HashMap<usize, (usize, usize)>,
	/// When each version of the SDT takes over.
	sdt: HashMap<u8, Duration>,
	error: Option<Error>,
}

struct Driver {
	schedule: Schedule<usize>,
	/// The continuity counters, numbered in wire order.
	counters: HashMap<Pid, u8>,
	run: Run,
}

impl Driver {
	/// Lay every slot `known` settles. Returns whether the output goes on.
	fn lay(&mut self, known: Option<u128>) -> bool {
		loop {
			let mut slot = match self.schedule.advance(known, false) {
				Ok(Some(slot)) => slot,
				Ok(None) => return true,
				Err(error) => {
					self.run.error = Some(error);
					return false;
				}
			};
			let wire = self.schedule.on_wire(slot.pcr);
			let clock = slot.clock.expect("the first tables name the clock");
			let (bytes, completions) = slot.layout(&adaptation_packet(clock, Some(wire)), &NULL_PACKET);
			let mut packets = packets(&bytes).to_vec();
			number(&mut packets, &mut self.counters);
			for (through, units) in completions {
				for unit in units {
					let known = self.run.completed.insert(unit, (self.run.laid.len(), through));
					assert_eq!(known, None, "unit {unit} completed twice");
				}
			}
			assert_eq!(
				pcr(&packets[0]),
				Some(wire),
				"slot {} does not open with its PCR",
				slot.index
			);
			assert!(packets[1..].iter().all(|packet| pcr(packet).is_none()));
			// The turn of the 33-bit clock nearest the slot's own time.
			let near = i128::try_from(slot.index).unwrap() * (i128::from(PCR_HZ) / 40);
			let wrap = i128::from(PCR_WRAP);
			let ahead = (i128::from(slot.pcr) - near + wrap / 2).rem_euclid(wrap) - wrap / 2;
			self.run.laid.push(Laid {
				index: slot.index,
				rate: slot.pace.map(|pace| pace.rate()),
				pcr: u128::try_from(near + ahead).unwrap(),
				discontinuity: slot.discontinuity,
				packets,
				clock,
			});
		}
	}
}

fn run(program: &Program) -> Run {
	let schedule = Schedule::<usize>::new(ms(program.window_ms));
	let origin = schedule.origin();
	let mut driver = Driver {
		schedule,
		counters: HashMap::new(),
		run: Run {
			laid: Vec::new(),
			pushed: Vec::new(),
			completed: HashMap::new(),
			sdt: HashMap::new(),
			error: None,
		},
	};
	let buffers = buffers(program);
	let pushes = pushes(program, origin, &buffers);
	// The clock, the tables and the SI, beside what the media need.
	let load = |remote: &Remote| if remote.spare { remote.rx } else { remote.load() };
	let needed = needed(&pushes) + program.remote.as_ref().map_or(0, load);
	let base = program
		.rate
		.map(|percent| (needed * percent / 100 + 300_000).max(2 * PACKET));
	let schedule = &mut driver.schedule;
	schedule.set_rate(base).unwrap();
	for (&on, &buffer) in &buffers {
		schedule.set_buffer(pid(on), buffer).unwrap();
	}

	let es = |on: u16, stream_type: StreamType| Es {
		stream_type: stream_type as u8,
		pid: pid(on),
		descriptors: Vec::new(),
	};
	let clock = clock_pid(program.clock, !program.audio.is_empty() && !program.audio[0].joins);
	schedule.set_clock(pid(clock));
	let mut streams = vec![es(VIDEO, StreamType::H264)];
	streams.extend(
		(AUDIO..)
			.zip(&program.audio)
			.filter(|(_, audio)| !audio.joins)
			.map(|(on, _)| es(on, StreamType::AdtsAac)),
	);
	streams.extend(program.remote.iter().map(|remote| Es {
		stream_type: remote.kind.0,
		pid: pid(REMOTE),
		descriptors: Vec::new(),
	}));
	let mut stated = Stated {
		pmt: Pmt {
			program_number: 1,
			pcr_pid: Some(pid(clock)),
			program_info: Vec::new(),
			streams,
		},
		version: 0,
		clock: program.clock,
		sdt: 0,
	};
	let mut rate = base;
	let mut sdt = program.sdt;
	let mut sdt_revised = sdt.is_some();
	let mut led: Option<Duration> = None;
	let mut psi = None;
	let mut changes = program.changes.clone();
	changes.sort_by_key(|&(at, _)| at);
	let mut changes = changes.into_iter().peekable();
	let mut revised = true;
	let mut added: Vec<Pid> = stated.pmt.streams.iter().map(|es| es.pid).collect();

	for (count, mut push) in pushes.into_iter().enumerate() {
		if !driver.lay(Some(push.known)) {
			return driver.run;
		}
		let schedule = &mut driver.schedule;
		while let Some((_, change)) = changes.next_if(|&(at, _)| push.at >= ms(program.length_ms) * u32::from(at) / 100)
		{
			let percent = |percent: u64| base.map(|base| base * percent / 100);
			match change {
				Change::Grow(bytes) => {
					let descriptor = |data: &[u8]| Descriptor {
						tag: 0x80,
						data: data.to_vec().into(),
					};
					stated.pmt.program_info = vec![0; bytes].chunks(250).map(descriptor).collect();
					revised = true;
				}
				Change::Clock(clock) => {
					stated.clock = clock;
					let audio = stated.pmt.streams.iter().any(|es| es.pid == pid(AUDIO));
					let clock = Some(pid(clock_pid(clock, audio)));
					revised |= stated.pmt.pcr_pid != clock;
					stated.pmt.pcr_pid = clock;
				}
				Change::Rate(to) if rate.is_some() => {
					rate = percent(to);
					// The tables lead again to carry it.
					led = None;
				}
				Change::Raise(to) if rate.is_some() => {
					let to = percent(to).unwrap();
					schedule.raise_rate(to).unwrap();
					rate = rate.max(Some(to));
				}
				Change::Rate(_) | Change::Raise(_) => {}
				Change::Sdt(bytes) => {
					if let Some((size, _)) = &mut sdt {
						*size = bytes;
						stated.sdt += 1;
						sdt_revised = true;
					}
				}
			}
		}
		if !stated.pmt.streams.iter().any(|es| es.pid == pid(push.pid)) {
			stated.pmt.streams.push(es(push.pid, StreamType::AdtsAac));
			added.push(pid(push.pid));
			revised = true;
		}
		if revised {
			stated.version += u8::from(count > 0);
			psi = Some(Arc::new(
				Psi::new(stated.packets(), stated.pmt.pcr_pid.unwrap()).unwrap(),
			));
		}
		if revised || led.is_none_or(|led| push.at >= led + ms(program.tables_ms)) {
			let mut tables = Tables::new(psi.clone().unwrap(), rate);
			tables.added = std::mem::take(&mut added);
			schedule.lead(tables);
			led = Some(push.at);
			revised = false;
		}
		if let Some((bytes, limit)) = sdt.filter(|_| std::mem::take(&mut sdt_revised)) {
			let si = Si::new(sdt_packets(bytes, stated.sdt), ms(limit / 2));
			let from = origin + ms(program.start_ms) + push.at;
			schedule.set_si((pid(SDT), 0x42), si, from).unwrap();
			driver.run.sdt.insert(stated.sdt, from);
		}
		schedule.complete(driver.run.pushed.len());
		let unit = match push.placed {
			Some(at) => Unit::placed(pid(push.pid), at, push.timing.decode, push.packets.clone()),
			None => Unit::new(pid(push.pid), push.timing, push.packets.clone()),
		};
		let unit = unit.with_keyframe(push.keyframe).with_frames(push.frames.clone());
		// Only a remote unit is refused, that a receiver could not hold or its own PID holds up, and
		// nothing else notices.
		let limit = match &program.remote {
			Some(remote) if push.pid == REMOTE => Duration::from_secs(remote.kind.1),
			_ => Duration::from_secs(1),
		};
		let hold = push
			.timing
			.decode
			.saturating_sub(push.placed.unwrap_or(push.timing.decode));
		match schedule.push(unit) {
			Ok(()) => assert!(hold <= limit, "a unit held for {hold:?}, over {limit:?}, is taken"),
			Err(error) => {
				let remote = program.remote.as_ref().filter(|_| push.pid == REMOTE);
				let refused = remote.is_some_and(|remote| match error {
					Error::Hold { limit: stated, .. } => stated == limit && hold > limit,
					Error::Unit { bytes, size, .. } => bytes > size && remote.buffer == Some(size),
					Error::Blocked(on) => on == pid(REMOTE) && (program.decode_order || !remote.modest()),
					_ => false,
				});
				assert!(refused, "a unit held for {hold:?} of {limit:?}: {error}");
				continue;
			}
		}
		push.pushed = driver
			.run
			.laid
			.last()
			.map_or(Duration::ZERO, |laid| PCR_INTERVAL * laid.index as u32);
		driver.run.pushed.push(push);
	}
	driver.lay(None);
	driver.run
}

/// The packets laid, timed from the first by their positions, with the clock checked against them.
fn timed(run: &Run) -> (Vec<Sent>, Vec<(f64, u64)>) {
	let zero = run.laid[0].pcr as f64 / PCR_HZ as f64;
	let seconds = |pcr: u128| (pcr - run.laid[0].pcr) as f64 / PCR_HZ as f64;
	let mut out = Vec::new();
	let mut rates: Vec<(f64, u64)> = Vec::new();
	let mut end = None;
	for (at, laid) in run.laid.iter().enumerate() {
		let packet = 1504.0 / laid.rate.unwrap() as f64;
		// The PCR marks the end of its base field, ten bytes in.
		let marked = seconds(laid.pcr) - packet * 80.0 / 1504.0;
		let mut start: f64 = match end.filter(|_| !laid.discontinuity) {
			Some(end) => end,
			None => marked,
		};
		assert!(
			(start - marked).abs() <= PCR_ACCURACY,
			"slot {} opens {:.0} ns from its PCR",
			laid.index,
			(start - marked) * 1e9
		);
		// Each slot's bytes are timed up to its boundary, a packet at the slowest rate either way.
		let boundary = (laid.index as f64 - 1.0) * PCR_INTERVAL.as_secs_f64() - zero;
		let slowest = 1504.0 / run.laid[..=at].iter().filter_map(|laid| laid.rate).min().unwrap() as f64;
		assert!(
			(start - boundary).abs() <= slowest + 1e-6,
			"slot {} opens {:.6} s from its boundary",
			laid.index,
			start - boundary
		);
		if rates.last().is_none_or(|&(_, rate)| Some(rate) != laid.rate) {
			rates.push((start, laid.rate.unwrap()));
		}
		for &packet_ in &laid.packets {
			out.push(Sent {
				start,
				end: start + packet,
				packet: packet_,
			});
			start += packet;
		}
		end = Some(start);
	}
	(out, rates)
}

/// The clock steps forward, never too far without saying so, whatever carries it.
fn check_clock(run: &Run) {
	for pair in run.laid.windows(2) {
		assert!(
			pair[1].index > pair[0].index && pair[1].pcr > pair[0].pcr,
			"the clock went back"
		);
		assert_eq!(pair[1].discontinuity, pair[1].index > pair[0].index + 1);
		let step = (pair[1].pcr - pair[0].pcr) as f64 / PCR_HZ as f64;
		assert!(step <= PCR_LIMIT || pair[1].discontinuity, "{step:.3} s between PCRs");
	}
}

/// Every packet's counter follows the one before it on its PID.
fn check_counters(run: &Run) {
	let mut seen: HashMap<Pid, u8> = HashMap::new();
	for laid in &run.laid {
		for packet in &laid.packets {
			let on = Pid::of(packet);
			if on == Pid::NULL {
				continue;
			}
			let carries = u8::from(!payload(packet).is_empty());
			let cc = packet[3] & 0xf;
			if let Some(last) = seen.insert(on, cc) {
				assert_eq!(cc, (last + carries) & 0xf, "counter on PID {on} in slot {}", laid.index);
			}
		}
	}
}

/// Each stream's payload comes out as it went in, and each unit completes at its last byte.
fn check_bytes(run: &Run) {
	let mut expected: HashMap<Pid, Vec<u8>> = HashMap::new();
	let mut ends: HashMap<Pid, Vec<(usize, usize)>> = HashMap::new();
	for (id, push) in run.pushed.iter().enumerate() {
		let stream = expected.entry(pid(push.pid)).or_default();
		for packet in packets(&push.packets) {
			stream.extend(payload(packet));
		}
		ends.entry(pid(push.pid)).or_default().push((stream.len(), id));
	}
	let mut sent: HashMap<Pid, usize> = HashMap::new();
	let mut keyframes = 0;
	for (slot, laid) in run.laid.iter().enumerate() {
		for (position, packet) in laid.packets.iter().enumerate() {
			let on = Pid::of(packet);
			let Some(stream) = expected.get(&on) else {
				continue;
			};
			let body = payload(packet);
			let from = sent.entry(on).or_default();
			let to = *from + body.len();
			assert_eq!(Some(body), stream.get(*from..to), "PID {on} at byte {from}");
			let ends = &ends[&on];
			let begins = *from == 0 && to > 0 || ends.iter().any(|&(end, _)| end == *from) && !body.is_empty();
			assert_eq!(starts(packet), begins, "unit start on PID {on} at byte {from}");
			keyframes += usize::from(packet[3] & 0x20 != 0 && packet[4] > 0 && packet[5] & 0x40 != 0);
			for &(end, id) in ends.iter().filter(|&&(end, _)| (*from + 1..=to).contains(&end)) {
				assert_eq!(end, to, "a packet carries two units");
				assert_eq!(
					run.completed.get(&id),
					Some(&(slot, position + 1)),
					"unit {id} completes"
				);
			}
			*from = to;
		}
	}
	if run.error.is_none() {
		for (on, stream) in &expected {
			assert_eq!(sent.get(on), Some(&stream.len()), "bytes out on PID {on}");
		}
		assert_eq!(run.completed.len(), run.pushed.len());
		assert_eq!(keyframes, run.pushed.iter().filter(|push| push.keyframe).count());
	}
}

/// Every packet and about when it goes out, in seconds from the first PCR: its slot's packets take
/// even turns.
fn positions(run: &Run) -> impl Iterator<Item = (f64, &TsPacket)> {
	run.laid.iter().flat_map(|laid| {
		let opens = (laid.pcr - run.laid[0].pcr) as f64 / PCR_HZ as f64;
		let turn = PCR_INTERVAL.as_secs_f64() / laid.packets.len() as f64;
		(laid.packets.iter().enumerate()).map(move |(position, packet)| (opens + turn * position as f64, packet))
	})
}

/// Every table comes round in time and in order, ahead of the streams and the clock it names.
fn check_tables(program: &Program, run: &Run) {
	let media: Vec<f64> = positions(run)
		.filter(|(_, packet)| {
			!matches!(Pid::of(packet).as_u16(), 0 | PMT | SDT | 0x1fff) && !payload(packet).is_empty()
		})
		.map(|(at, _)| at)
		.collect();
	// The tables owe nothing to a clock running on without media, and wait behind overdue units where
	// a remote sender's flood leaves no room for them.
	let short = |remote: &Remote| !remote.spare || program.rate.is_some_and(|percent| percent < 100);
	let floods = program.remote.as_ref().is_some_and(short);
	let in_time = |on: u16, from: f64, to: f64| {
		if floods {
			return;
		}
		let limit = match on {
			SDT => program.sdt.unwrap().1 as f64 / 1e3,
			_ => TABLE_LIMIT,
		};
		let between = media.iter().copied().filter(|at| (from..to).contains(at));
		let times: Vec<f64> = [from].into_iter().chain(between).chain([to]).collect();
		let silence: f64 = times
			.windows(2)
			.map(|pair| pair[1] - pair[0])
			.filter(|&gap| gap > LULL)
			.sum();
		assert!(
			to - from - silence <= limit,
			"PID {on} has no table from {from:.3} to {to:.3}, {silence:.3} of it silent"
		);
	};
	let mut last: HashMap<u16, f64> = HashMap::new();
	let mut readers: HashMap<u16, SectionReassembler> = HashMap::new();
	let mut multiplex = Multiplex::default();
	let mut pmt: Option<(u8, Pmt)> = None;
	let mut sdt = None;
	let mut times = positions(run).map(|(at, _)| at);
	for laid in &run.laid {
		let named = pmt.as_ref().and_then(|(_, pmt)| pmt.pcr_pid);
		assert!(
			named.is_none() || named == Some(laid.clock),
			"slot {} is clocked on PID {}",
			laid.index,
			laid.clock
		);
		for packet in &laid.packets {
			let at = times.next().unwrap();
			let on = Pid::of(packet).as_u16();
			if payload(packet).is_empty() || on == 0x1fff {
				continue;
			}
			if !matches!(on, 0 | PMT | SDT) {
				let known = pmt
					.as_ref()
					.is_some_and(|(_, pmt)| pmt.streams.iter().any(|es| es.pid.as_u16() == on));
				assert!(known, "PID {on} went out ahead of its PMT");
				continue;
			}
			if starts(packet) {
				in_time(on, last.insert(on, at).unwrap_or(at), at);
			}
			let mut whole = Vec::new();
			readers
				.entry(on)
				.or_default()
				.push(packet, multiplex.packet(packet), &mut whole)
				.unwrap();
			for section in whole {
				let version = section[5] >> 1 & 31;
				match on {
					PMT => {
						let table = Pmt::parse(&section).expect("a whole PMT");
						if let Some((before, last)) = &pmt {
							assert!(version >= *before, "PMT version {version} follows {before}");
							assert!(version > *before || table == *last);
						}
						pmt = Some((version, table));
					}
					SDT => {
						assert!(
							sdt.is_none_or(|before| version >= before),
							"SDT version {version} follows {sdt:?}"
						);
						sdt = Some(version);
						let zero = run.laid[0].pcr as f64 / PCR_HZ as f64;
						let from = run.sdt[&version].as_secs_f64() - zero;
						// A slot opens up to a packet ahead of its boundary, two at the least rate.
						assert!(
							at + PCR_INTERVAL.as_secs_f64() / 2.0 >= from,
							"SDT version {version} goes out at {at:.3}, ahead of {from:.3}"
						);
					}
					_ => {}
				}
			}
		}
	}
	for (on, at) in last {
		in_time(on, at, media.last().copied().unwrap_or(at).max(at));
	}
}

/// Each placed unit begins no sooner than its placement. Its own PID holds it up for no longer than
/// the window or a second from then, or from being pushed, and the multiplex for no longer again: past
/// that the output fails rather than queue on.
fn check_placed(program: &Program, run: &Run, sent: &[Sent], zero: f64) {
	// Its first byte's place in its PID's payload.
	let mut through: HashMap<u16, usize> = HashMap::new();
	let mut placed: HashMap<(u16, usize), &Push> = HashMap::new();
	for push in &run.pushed {
		let from = through.entry(push.pid).or_default();
		if push.placed.is_some() {
			placed.insert((push.pid, *from), push);
		}
		*from += packets(&push.packets)
			.iter()
			.map(|packet| payload(packet).len())
			.sum::<usize>();
	}
	let end = sent.last().map_or(0.0, |sent| sent.end);
	let limit = |push: &Push| {
		let from = push.placed.unwrap().max(push.pushed).as_secs_f64() - zero;
		// Slots open up to a slot apart, and the one that opens by then may still take it.
		from + 2.0 * (program.window_ms as f64 / 1e3).max(1.0) + 2.0 * PCR_INTERVAL.as_secs_f64()
	};
	let mut before: HashMap<u16, usize> = HashMap::new();
	for sent in sent {
		let (on, body) = (Pid::of(&sent.packet).as_u16(), payload(&sent.packet).len());
		let from = before.entry(on).or_default();
		if let Some(push) = placed.remove(&(on, *from)).filter(|_| body > 0) {
			let header = (188 - body) as f64 / 188.0;
			let begins = sent.start + (sent.end - sent.start) * header;
			let at = push.placed.unwrap().as_secs_f64() - zero;
			assert!(begins + 1e-6 >= at, "PID {on}: placed {:.6} s early", at - begins);
			assert!(
				begins <= limit(push) + 1e-6,
				"PID {on}: placed at {at:.3}, begins at {begins:.3}"
			);
		}
		*from += body;
	}
	for push in placed.values() {
		assert!(end <= limit(push), "PID {} still waits at {end:.3}", push.pid);
	}
}

/// The receiver's buffers hold what the wire feeds them.
fn check_receiver(program: &Program, run: &Run) {
	let (sent, rates) = timed(run);
	let zero = run.laid[0].pcr as f64 / PCR_HZ as f64;
	let on = |pids: &[u16]| -> Vec<Sent> {
		sent.iter()
			.filter(|sent| pids.contains(&Pid::of(&sent.packet).as_u16()))
			.copied()
			.collect()
	};
	check_placed(program, run, &sent, zero);
	let system = on(&[0, PMT]);
	let passes = receiver::transport("TBsys", &system, 1_000_000, 512);
	receiver::system(&system, &passes, &rates);
	for (pid_, buffer) in buffers(program) {
		let name = format!("PID {pid_}");
		let sent = on(&[pid_]);
		let passes = receiver::transport(&name, &sent, buffer.rate, buffer.transport);
		let passes = match buffer.leak {
			Some(leak) => receiver::multiplexing(&name, &sent, &passes, leak),
			None => passes,
		};
		let Some(size) = buffer.size else {
			continue;
		};
		let mut removals = Vec::new();
		let mut through = 0;
		let end = sent.last().map_or(0.0, |sent| sent.end);
		for push in run.pushed.iter().filter(|push| push.pid == pid_) {
			let body: usize = packets(&push.packets).iter().map(|packet| payload(packet).len()).sum();
			let frames: Vec<_> = if push.frames.is_empty() {
				vec![(push.timing.decode, body)]
			} else {
				let header = body - push.frames.iter().map(|frame| frame.bytes).sum::<usize>();
				let bytes = push.frames.iter().enumerate();
				bytes
					.map(|(k, frame)| (frame.decode, frame.bytes + if k == 0 { header } else { 0 }))
					.collect()
			};
			for (decode, bytes) in frames {
				through += bytes;
				let decode = decode.as_secs_f64() - zero;
				removals.push(Removal {
					through,
					decode,
					// An error cuts the output short of what decodes after it.
					due: push.placed.is_none() && (run.error.is_none() || decode <= end),
				});
			}
		}
		// Data that decodes before what is ahead of it makes no sense of a buffer.
		if removals.is_sorted_by(|a, b| a.decode <= b.decode) {
			receiver::decoder(&name, &sent, &passes, &removals, size);
		}
	}
}

/// Without a rate, each unit is whole by the slot it is due in.
fn check_unpadded(run: &Run) {
	assert!(
		run.error.is_none(),
		"unpadded output misses no deadline: {:?}",
		run.error
	);
	for (id, push) in run.pushed.iter().enumerate() {
		let (slot, _) = run.completed[&id];
		let index = run.laid[slot].index;
		if push.placed.is_none() {
			assert!(
				index <= kodecs_mpegts::schedule::slot(push.timing.by),
				"unit {id} is late, in slot {index}"
			);
		}
	}
	for laid in &run.laid {
		assert_eq!(
			laid.pcr,
			(laid.index - 1) * u128::from(PCR_HZ / 40),
			"slot {}",
			laid.index
		);
	}
}

fn check(program: &Program) {
	let run = run(program);
	if let Some(error) = &run.error {
		assert!(matches!(error, Error::Late { .. } | Error::Rate { .. }), "{error}");
		assert!(!program.roomy(), "{error}");
	}
	if run.laid.is_empty() {
		return;
	}
	check_clock(&run);
	check_counters(&run);
	check_bytes(&run);
	check_tables(program, &run);
	match program.rate {
		Some(_) => check_receiver(program, &run),
		None => check_unpadded(&run),
	}
}

fn clock() -> impl Strategy<Value = Clock> {
	prop_oneof![
		3 => Just(Clock::Video),
		2 => Just(Clock::Audio),
		2 => Just(Clock::Alone),
		1 => Just(Clock::Pmt),
	]
}

fn video() -> impl Strategy<Value = Video> {
	(
		prop::sample::select(vec![24, 25, 30, 50, 60]),
		500_000..20_000_000u64,
		any::<bool>(),
		200..1_500u64,
		prop::collection::vec(1..20u32, 1..12),
	)
		.prop_map(|(fps, bits, leak, buffer_ms, sizes)| Video {
			fps,
			bits,
			leak,
			buffer_ms,
			sizes,
		})
}

fn audio() -> impl Strategy<Value = Audio> {
	(
		prop::sample::select(vec![960, 1024, 1152, 1536]),
		32..600usize,
		1..6usize,
		prop::option::weighted(0.3, 25..300u64),
		15..200u64,
		prop::bool::weighted(0.2),
	)
		.prop_map(|(samples, bytes, pack, placed, reach_ms, joins)| Audio {
			samples,
			bytes,
			// A PES arrives whole while the one before it decodes, so both fit.
			pack: pack.min(1_700 / bytes).max(1),
			placed,
			reach_ms,
			joins,
		})
}

fn remote() -> impl Strategy<Value = Remote> {
	// A decode time a receiver can wait for, or minutes to days off.
	let ahead = prop_oneof![4 => 0..1_200u64, 1 => 5_000..70_000u64, 1 => 0..(1u64 << 32)];
	// Half a minute ahead is long past the program's end.
	let behind = prop_oneof![6 => Just(0), 2 => 0..5_000i64, 1 => -3_000..0i64, 1 => -30_000..0i64];
	(
		prop::sample::select(vec![(0x06, 1), (0x0f, 1), (0x1b, 10), (0x24, 10), (0x02, 60)]),
		5..300u64,
		1..40usize,
		200_000..4_000_000u64,
		(
			prop::option::of(2_000..60_000usize),
			any::<bool>(),
			prop::collection::vec((behind, ahead), 1..8),
		),
	)
		.prop_map(|(kind, every_ms, packets, rx, (buffer, spare, units))| Remote {
			kind,
			every_ms,
			packets,
			rx,
			buffer,
			spare,
			units,
		})
}

fn change() -> impl Strategy<Value = Change> {
	prop_oneof![
		(1..900usize).prop_map(Change::Grow),
		clock().prop_map(Change::Clock),
		(100..300u64).prop_map(Change::Rate),
		(100..300u64).prop_map(Change::Raise),
		(1..700usize).prop_map(Change::Sdt),
	]
}

fn program() -> impl Strategy<Value = Program> {
	let wrap_ms = PCR_WRAP / (PCR_HZ / 1_000);
	(
		(
			// From the start of the clock, or across its wrap.
			prop_oneof![Just(0), 0..10_000u64, wrap_ms - 4_000..wrap_ms],
			500..2_500u64,
			prop_oneof![Just(0), 0..1_000u64],
			prop_oneof![2 => Just(None), 5 => (130..400u64).prop_map(Some), 2 => (40..100u64).prop_map(Some)],
			prop::option::weighted(0.2, 400..3_000u64),
		),
		video(),
		(
			prop::collection::vec(audio(), 0..4),
			prop::option::weighted(0.3, remote()),
		),
		clock(),
		150..500u64,
		prop::option::of((1..700usize, 400..2_000u64)),
		prop::collection::vec((1..100u8, change()), 0..4),
		any::<bool>(),
	)
		.prop_map(
			|(
				(start_ms, length_ms, window_ms, rate, gap_ms),
				video,
				(audio, remote),
				clock,
				tables_ms,
				sdt,
				changes,
				decode_order,
			)| Program {
				start_ms,
				length_ms,
				window_ms,
				rate,
				video,
				audio,
				remote,
				clock,
				tables_ms,
				sdt,
				changes,
				gap_ms,
				decode_order,
			},
		)
}

/// A program of 25 pictures a second alike, within `bits` b/s, sent up to `window_ms` ahead.
fn pictures(length_ms: u64, window_ms: u64, bits: u64, rate: Option<u64>) -> Program {
	Program {
		start_ms: 0,
		length_ms,
		window_ms,
		rate,
		video: Video {
			fps: 25,
			bits,
			leak: false,
			buffer_ms: window_ms.max(200),
			sizes: vec![1],
		},
		audio: Vec::new(),
		remote: None,
		clock: Clock::Video,
		tables_ms: 150,
		sdt: None,
		changes: Vec::new(),
		gap_ms: None,
		decode_order: false,
	}
}

/// The next slot's PCR rides the PID the tables move the clock to, which may be filling its
/// transport buffer as they go out.
#[test]
fn the_clock_moves_onto_a_busy_pid() {
	check(&Program {
		video: Video {
			buffer_ms: 616,
			sizes: vec![11, 18],
			..pictures(0, 600, 17_873_102, None).video
		},
		audio: vec![
			Audio {
				samples: 960,
				bytes: 86,
				pack: 2,
				placed: None,
				reach_ms: 25,
				joins: false,
			},
			Audio {
				samples: 1_152,
				bytes: 180,
				pack: 3,
				placed: None,
				reach_ms: 75,
				joins: false,
			},
		],
		clock: Clock::Audio,
		changes: vec![(1, Change::Rate(250)), (40, Change::Clock(Clock::Video))],
		..pictures(2_441, 600, 17_873_102, Some(229))
	});
}

/// A picture released with a copy of an SI table may stand behind a backlog past its limit.
#[test]
fn a_backlog_holds_up_no_si() {
	check(&Program {
		sdt: Some((1, 400)),
		..pictures(715, 925, 3_799_262, Some(40))
	});
}

/// Of two versions of an SI table behind a backlog, the first to go out ends the one in force.
#[test]
fn si_in_force_ends_with_the_first_revision() {
	check(&Program {
		video: Video {
			fps: 30,
			buffer_ms: 575,
			..pictures(0, 600, 2_629_975, None).video
		},
		clock: Clock::Alone,
		sdt: Some((1, 1_030)),
		changes: vec![(20, Change::Sdt(1)), (32, Change::Sdt(1))],
		..pictures(1_718, 600, 2_629_975, Some(68))
	});
}

/// The tables in force come round while a revision stands behind a backlog.
#[test]
fn a_backlog_holds_up_no_tables() {
	check(&Program {
		video: Video {
			fps: 24,
			..pictures(0, 775, 1_403_914, None).video
		},
		clock: Clock::Alone,
		changes: vec![(36, Change::Grow(1))],
		..pictures(1_190, 775, 1_403_914, Some(40))
	});
}

/// Nor does the backlog come between a PAT and its PMT.
#[test]
fn a_backlog_parts_no_tables() {
	check(&Program {
		video: Video {
			sizes: vec![9, 1, 1, 1, 1, 1, 4, 3],
			..pictures(0, 760, 7_467_840, None).video
		},
		tables_ms: 321,
		sdt: Some((540, 400)),
		changes: vec![(33, Change::Grow(1))],
		..pictures(975, 700, 7_467_840, Some(66))
	});
}

/// After a pause longer than their limit, the tables in force do not hold up their revision.
#[test]
fn a_pause_holds_up_no_tables() {
	let program = Program {
		video: Video {
			buffer_ms: 100,
			..pictures(0, 0, 3_000_000, None).video
		},
		changes: vec![(50, Change::Grow(300))],
		gap_ms: Some(450),
		..pictures(2_000, 0, 3_000_000, Some(100))
	};
	assert!(run(&program).error.is_none());
	check(&program);
}

/// Tables due now go out though the lane they share is held by some led far ahead.
#[test]
fn tables_due_sooner_hurry_those_before_them() {
	let program = pictures(667, 500, 3_928_042, Some(130));
	check(&Program {
		video: Video {
			fps: 24,
			sizes: vec![3, 1, 1, 7],
			..program.video.clone()
		},
		audio: vec![Audio {
			samples: 960,
			bytes: 32,
			pack: 1,
			placed: Some(25),
			reach_ms: 15,
			joins: true,
		}],
		tables_ms: 167,
		..program
	});
}

/// Growing the tables keeps the ones in force coming round until the new ones go out, though a clock
/// on the PMT's PID leaves Bsys little room for either.
/// https://github.com/moq-dev/kodecs/issues/521
#[test]
fn growing_tables_keep_coming_round() {
	check(&Program {
		video: Video {
			fps: 50,
			buffer_ms: 390,
			sizes: vec![13, 4, 18, 2, 6, 15, 6],
			..pictures(0, 500, 2_728_114, None).video
		},
		clock: Clock::Pmt,
		changes: vec![(12, Change::Grow(517)), (67, Change::Grow(1))],
		..pictures(2_090, 375, 2_728_114, Some(85))
	});
}

/// The multiplex rate rises and falls between system packets, and Rsys with it.
#[test]
fn tables_grow_as_the_rate_moves() {
	check(&Program {
		video: Video {
			fps: 24,
			..pictures(0, 0, 13_732_675, None).video
		},
		tables_ms: 209,
		changes: vec![
			(73, Change::Clock(Clock::Audio)),
			(69, Change::Rate(252)),
			(13, Change::Grow(525)),
		],
		..pictures(1_028, 0, 13_732_675, Some(162))
	});
}

/// The grid's own copy goes out in time for one led behind it.
#[test]
fn a_repeat_holds_up_no_tables_led() {
	let program = pictures(1_350, 0, 2_146_108, Some(130));
	check(&Program {
		video: Video {
			sizes: vec![11, 1, 1, 1, 1, 3, 12, 6, 1],
			..program.video.clone()
		},
		audio: vec![Audio {
			samples: 1_024,
			bytes: 32,
			pack: 1,
			placed: None,
			reach_ms: 15,
			joins: false,
		}],
		tables_ms: 214,
		..program
	});
}

/// Tables a copy sent sooner covers still count from where they were led, ahead of the stream they add.
#[test]
fn covered_tables_lead_the_stream_they_add() {
	let audio = |placed, reach_ms, joins| Audio {
		samples: 960,
		bytes: 32,
		pack: 1,
		placed,
		reach_ms,
		joins,
	};
	let program = pictures(500, 25, 500_000, None);
	check(&Program {
		video: Video {
			fps: 24,
			..program.video.clone()
		},
		audio: vec![audio(Some(217), 25, false), audio(None, 15, true)],
		..program
	});
}

/// More versions at once than Bsys passes ahead of a placed unit, which misses no deadline.
#[test]
fn tables_ahead_of_a_placed_unit_miss_no_deadline() {
	let audio = |placed| Audio {
		samples: 960,
		bytes: 32,
		pack: 1,
		placed,
		reach_ms: 15,
		joins: true,
	};
	check(&Program {
		audio: vec![audio(None), audio(None), audio(Some(201))],
		clock: Clock::Audio,
		tables_ms: 161,
		changes: vec![(27, Change::Rate(140)), (17, Change::Clock(Clock::Video))],
		decode_order: true,
		..pictures(1_200, 0, 500_000, Some(130))
	});
}

/// A remote stream sent faster than its own transport buffer passes loses only what that has no time
/// for: with room for the rest in the multiplex, nothing fails, however near its limit it stays.
#[test]
fn a_flood_past_its_own_buffer_fails_nothing() {
	for (fps, bits, packets, rx, length_ms, hold) in [
		(30, 7_015_777, 10, 200_000, 973, 290),
		(24, 2_057_251, 4, 200_000, 900, 397),
		(50, 7_753_600, 5, 200_000, 1_053, 275),
		(25, 5_215_462, 2, 200_000, 1_601, 430),
		(24, 500_000, 13, 318_782, 1_200, 5_000),
	] {
		let mut program = pictures(length_ms, 0, bits, Some(130));
		program.video.fps = fps;
		program.remote = Some(Remote {
			kind: (2, 60),
			every_ms: 5,
			packets,
			rx,
			buffer: None,
			spare: true,
			units: vec![(0, hold)],
		});
		check(&program);
	}
}

proptest! {
	/// The packets a schedule lays keep the T-STD, the media, the clock and the tables whole.
	#[test]
	fn the_wire_keeps_the_receiver_whole(program in program()) {
		check(&program);
	}
}
