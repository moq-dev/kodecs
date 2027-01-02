//! Differential tests comparing the pre-port Rust reference implementations of
//! `release_clock::Clock`, `step::Steps`, and `schedule::Slot::layout` / `Psi` against the
//! cohesive Rattle-backed implementations over deterministic seeded inputs.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bytes::Bytes;

use crate::clock::PCR_OFFSET;
use crate::engine::{BadInterval, Continuity, Follow, Recovery};
use crate::error::{malformed, unsupported};
use crate::health::Continuation;
use crate::mux_rate::PCR_WRAP;
use crate::packet::{
	PACKET_SIZE, PatReader, PmtReader, TsPacket, VersionNumber, adaptation_valid, discontinuity_indicator, pcr,
};
use crate::pes::STAGING_BYTES_MAX;
use crate::psi::{self, Association, Es, Pat, Pmt};
use crate::release_clock;
use crate::write::{NULL_PACKET, adaptation_packet, section_packets};
use crate::{Error, Pid};

/// Simple deterministic xorshift64 PRNG so seeded differential cases are 100% reproducible.
struct Rng(u64);

impl Rng {
	fn new(seed: u64) -> Self {
		Self(seed ^ 0x9e37_79b9_7f4a_7c15)
	}

	fn next(&mut self) -> u64 {
		let mut x = self.0;
		x ^= x << 13;
		x ^= x >> 7;
		x ^= x << 17;
		self.0 = x;
		x
	}

	fn usize(&mut self, bound: usize) -> usize {
		(self.next() as usize) % bound
	}
}

// ---------------------------------------------------------------------------
// Pre-port Rust reference implementation of `release_clock::Clock`
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RefTables {
	pat_counter: Continuity,
	pmt_counter: Continuity,
	pat: PatReader,
	pmt: PmtReader,
	association: Option<Association>,
	pmt_pcr_pid: Option<Pid>,
}

impl RefTables {
	fn try_clone(&self) -> crate::Result<Self> {
		Ok(Self {
			pat: self.pat.try_clone()?,
			pmt: self.pmt.try_clone()?,
			..*self
		})
	}

	fn follows(&self, pid: Pid) -> bool {
		pid == Pid::PAT || self.association.is_some_and(|program| pid == program.pmt_pid)
	}

	fn read(&mut self, program: Option<u16>, pid: Pid, packet: &[u8; PACKET_SIZE]) -> crate::Result<()> {
		if pid == Pid::PAT {
			let mut counter = self.pat_counter;
			let continuation = Continuation::of(counter.observe(packet).0);
			if let Some(psi::PatUpdate::Changed(pat)) = self.pat.push(packet, continuation, &mut 0)? {
				let association = pat.programs.into_iter().find(|entry| {
					entry.program_number != 0 && program.is_none_or(|wanted| wanted == entry.program_number)
				});
				if let Some(Association { pmt_pid, .. }) = association
					&& (pmt_pid == Pid::PAT || pmt_pid == Pid::NULL)
				{
					self.pat.forget();
					return Err(malformed!("invalid PMT PID {pmt_pid}"));
				}
				if association != self.association {
					self.association = association;
					self.pmt = PmtReader::default();
					self.pmt_counter = Continuity::default();
					self.pmt_pcr_pid = None;
				}
			}
			self.pat_counter = counter;
		} else if let Some(program) = &self.association
			&& pid == program.pmt_pid
		{
			let mut counter = self.pmt_counter;
			let continuation = Continuation::of(counter.observe(packet).0);
			for pmt in self.pmt.read(packet, continuation, &mut 0)? {
				if pmt.program_number == program.program_number {
					self.pmt_pcr_pid = pmt.pcr_pid;
				}
			}
			self.pmt_counter = counter;
		}
		Ok(())
	}
}

struct RefCursor<T> {
	payload: Bytes,
	keyframe: bool,
	arrived: Instant,
	read: Instant,
	attached: Option<T>,
	from: usize,
	cursor: usize,
	after_loss: bool,
}

struct RefClock<T> {
	declared: Option<Pid>,
	program: Option<u16>,
	tables: RefTables,
	probed: u64,
	probe_loss: bool,
	offset: u64,
	pending_break: bool,
	after_loss: bool,
	recovery: Recovery,
	pending: VecDeque<(u64, release_clock::Timed<T>)>,
	ready: VecDeque<release_clock::Timed<T>>,
	pending_bytes: usize,
	input: VecDeque<RefCursor<T>>,
}

impl<T> Default for RefClock<T> {
	fn default() -> Self {
		Self {
			declared: None,
			program: None,
			tables: RefTables::default(),
			probed: 0,
			probe_loss: false,
			offset: 0,
			pending_break: false,
			after_loss: false,
			recovery: Recovery::new(),
			pending: VecDeque::new(),
			ready: VecDeque::new(),
			pending_bytes: 0,
			input: VecDeque::new(),
		}
	}
}

fn bad_interval(_: BadInterval) -> Error {
	unsupported!("invalid PCR interval")
}

impl<T> RefClock<T> {
	fn is_empty(&self) -> bool {
		self.input.is_empty() && self.pending.is_empty() && self.ready.is_empty()
	}

	fn restarts(&self) -> u64 {
		self.recovery.restarts()
	}

	fn held(&self) -> Vec<(Option<Duration>, Vec<u8>)> {
		let ready = self.ready.iter().map(|run| (Some(run.timestamp), run.payload.to_vec()));
		let pending = self.pending.iter().map(|(_, run)| (None, run.payload.to_vec()));
		let input = self
			.input
			.iter()
			.map(|input| (None, input.payload.get(input.from..).unwrap_or_default().to_vec()));
		ready.chain(pending).chain(input).collect()
	}

	fn declare(&mut self, pid: Option<Pid>, program: Option<u16>) -> crate::Result<()> {
		if pid.is_some_and(|pid| pid == Pid::PAT || pid == Pid::NULL) {
			return Err(unsupported!("invalid MPEG-TS PCR PID"));
		}
		if self.declared != pid || self.program != program {
			self.declared = pid;
			self.program = program;
			self.tables = RefTables::default();
		}
		Ok(())
	}

	fn pid(&self) -> Option<Pid> {
		self.declared.or(self.tables.pmt_pcr_pid)
	}

	fn push(&mut self, frame: release_clock::Input<T>) -> crate::Result<()> {
		let (packets, rest) = frame.payload.as_chunks::<PACKET_SIZE>();
		if packets.is_empty() || !rest.is_empty() || packets.iter().any(|&[sync, ..]| sync != 0x47) {
			return Err(Error::InvalidObject);
		}
		self.input.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
		if !self.recovery.started() && self.pid().is_none() {
			self.probe(packets)?;
		}
		let probe_loss = std::mem::take(&mut self.probe_loss);
		self.input.push_back(RefCursor {
			payload: frame.payload,
			keyframe: frame.keyframe,
			arrived: frame.arrived,
			read: frame.read,
			attached: Some(frame.attached),
			from: 0,
			cursor: 0,
			after_loss: frame.after_loss || probe_loss,
		});
		Ok(())
	}

	fn probe(&mut self, packets: &[TsPacket]) -> crate::Result<()> {
		let mut staged = None;
		let mut probed = self.probed;
		for packet in packets {
			probed = probed.saturating_add(PACKET_SIZE as u64);
			if probed.saturating_sub(self.offset) > STAGING_BYTES_MAX as u64 {
				return Err(Error::MissingClock {
					when: "the MPEG-TS probe budget was exhausted",
				});
			}
			let pid = Pid::of(packet);
			if !staged.as_ref().unwrap_or(&self.tables).follows(pid) {
				continue;
			}
			let tables = match &mut staged {
				Some(tables) => tables,
				None => staged.insert(self.tables.try_clone()?),
			};
			tables.read(self.program, pid, packet)?;
			if tables.pmt_pcr_pid.is_some() {
				break;
			}
		}
		if let Some(tables) = staged {
			self.tables = tables;
		}
		self.probed = probed;
		Ok(())
	}

	fn loss(&mut self) -> crate::Result<()> {
		if !self.recovery.started() && self.pid().is_none() {
			self.probe_loss = true;
			return Ok(());
		}
		self.gap()
	}

	fn gap(&mut self) -> crate::Result<()> {
		self.drain(false, false)?;
		self.recovery.lose();
		self.after_loss = true;
		Ok(())
	}

	fn next(&mut self, immediate: bool) -> crate::Result<Option<release_clock::Timed<T>>> {
		loop {
			if let Some(ready) = self.ready.pop_front() {
				return Ok(Some(ready));
			}
			if !self.recovery.started() && self.pid().is_none() {
				return Ok(None);
			}
			let Some(mut input) = self.input.pop_front() else {
				return Ok(None);
			};
			if std::mem::take(&mut input.after_loss) {
				self.gap()?;
			}
			while input.cursor < input.payload.len() {
				let to = input.cursor + PACKET_SIZE;
				let packet = input
					.payload
					.get(input.cursor..)
					.and_then(|tail| tail.first_chunk::<PACKET_SIZE>())
					.ok_or(Error::InvalidObject)?;
				let pid = Pid::of(packet);
				let at = self.offset;
				if at >= self.probed
					&& self.declared.is_none()
					&& self.tables.follows(pid)
					&& let Err(error) = self.tables.read(self.program, pid, packet)
				{
					self.input.push_front(input);
					return Err(error);
				}
				self.offset = self.offset.saturating_add(PACKET_SIZE as u64);
				if self.pid() == Some(pid) && packet[1] & 0x80 == 0 && adaptation_valid(packet) {
					self.pending_break |= discontinuity_indicator(packet);
					if let Some(raw) = pcr(packet) {
						self.enqueue(&mut input, at)?;
						self.sample(pid, raw, at.saturating_add(PCR_OFFSET))?;
						input.cursor = to;
						if !self.ready.is_empty() {
							break;
						}
						continue;
					}
				}
				input.cursor = to;
			}
			if input.cursor < input.payload.len() {
				self.input.push_front(input);
			} else {
				self.enqueue(&mut input, self.offset)?;
				self.drain(true, immediate)?;
			}
		}
	}

	fn finish(&mut self) -> crate::Result<()> {
		if self.pending.is_empty() && self.input.is_empty() {
			return Ok(());
		}
		if !self.recovery.started() {
			if self.pid().is_none() {
				return Err(Error::MissingClock { when: "input ended" });
			}
			return Err(unsupported!("no PCR found in the transport stream"));
		}
		self.drain(false, false)
	}

	fn discard_unclocked(&mut self) -> bool {
		if self.recovery.started() || self.is_empty() {
			return false;
		}
		self.input.clear();
		self.pending.clear();
		self.pending_bytes = 0;
		self.probed = self.offset;
		true
	}

	fn estimate(&self) -> crate::Result<Option<Duration>> {
		if self.recovery.empty() {
			return Ok(None);
		}
		let Some((at, _)) = self.pending.front() else {
			return Ok(None);
		};
		self.timestamp(*at)
	}

	fn has_rate(&self) -> bool {
		self.recovery.has_rate()
	}

	fn extrapolate(&mut self) -> crate::Result<()> {
		let timestamp = self
			.estimate()?
			.ok_or_else(|| unsupported!("no pending run to extrapolate"))?;
		self.make_ready(timestamp)
	}

	fn enqueue(&mut self, input: &mut RefCursor<T>, end: u64) -> crate::Result<()> {
		if input.from == input.cursor {
			return Ok(());
		}
		let payload = input.payload.slice(input.from..input.cursor);
		let at = end.saturating_sub(payload.len() as u64);
		let payload = if payload.len() < input.payload.len() / 2 {
			Bytes::copy_from_slice(&payload)
		} else {
			payload
		};
		self.pending_bytes = crate::engine::reserve(self.pending_bytes, payload.len(), STAGING_BYTES_MAX)
			.ok_or(Error::Limit(crate::error::LimitKind::ReleaseClockBuffer))?;
		self.pending.push_back((
			at,
			release_clock::Timed {
				payload,
				keyframe: input.from == 0 && input.keyframe,
				timestamp: Duration::ZERO,
				arrived: input.arrived,
				read: input.read,
				restart: self.recovery.restarts(),
				after_loss: std::mem::take(&mut self.after_loss),
				provisional: false,
				pcr_pid: self.recovery.pid().map(Pid).or(self.pid()),
				attached: input.attached.take(),
			},
		));
		input.from = input.cursor;
		Ok(())
	}

	fn sample(&mut self, pid: Pid, raw: u64, at: u64) -> crate::Result<()> {
		let flagged = std::mem::take(&mut self.pending_break);
		let follow = self.recovery.follow(pid.as_u16(), raw, flagged);
		if matches!(follow, Follow::Restarts) {
			self.drain(false, false)?;
			self.after_loss = true;
		}
		let opening = self.pending.front().map(|(at, _)| *at);
		self.recovery
			.sample(pid.as_u16(), raw, at, follow, opening)
			.map_err(bad_interval)?;
		self.drain(true, false)?;
		self.recovery.trim();
		Ok(())
	}

	fn drain(&mut self, interpolating: bool, immediate: bool) -> crate::Result<()> {
		while let Some((at, _)) = self.pending.front() {
			if !self.recovery.releases(*at, interpolating, immediate) {
				break;
			}
			let timestamp = self.timestamp(*at)?.ok_or_else(|| unsupported!("missing PCR sample"))?;
			self.make_ready(timestamp)?;
		}
		Ok(())
	}

	fn timestamp(&self, at: u64) -> crate::Result<Option<Duration>> {
		let micros = self.recovery.micros(at).map_err(bad_interval)?;
		Ok(micros.map(Duration::from_micros))
	}

	fn make_ready(&mut self, timestamp: Duration) -> crate::Result<()> {
		let (_, mut item) = self.pending.pop_front().ok_or_else(|| unsupported!("no pending run"))?;
		self.recovery.commit(timestamp.as_micros() as u64);
		item.timestamp = timestamp;
		item.provisional = !self.has_rate();
		self.pending_bytes -= item.payload.len();
		self.ready.push_back(item);
		Ok(())
	}
}

#[derive(Debug, PartialEq, Eq)]
struct TimedKey {
	payload: Vec<u8>,
	keyframe: bool,
	timestamp: Duration,
	arrived: Instant,
	read: Instant,
	restart: u64,
	after_loss: bool,
	provisional: bool,
	pcr_pid: Option<Pid>,
	attached: Option<u32>,
}

fn timed_key(run: &release_clock::Timed<u32>) -> TimedKey {
	TimedKey {
		payload: run.payload.to_vec(),
		keyframe: run.keyframe,
		timestamp: run.timestamp,
		arrived: run.arrived,
		read: run.read,
		restart: run.restart,
		after_loss: run.after_loss,
		provisional: run.provisional,
		pcr_pid: run.pcr_pid,
		attached: run.attached,
	}
}

fn err_tag<T>(res: &crate::Result<T>) -> Option<String> {
	res.as_ref().err().map(ToString::to_string)
}

fn pat_packets(version: u8, cc: &mut u8, programs: &[(u16, u16)]) -> Vec<u8> {
	let pat = Pat {
		transport_stream_id: 1,
		programs: programs
			.iter()
			.map(|&(program_number, pid)| Association {
				program_number,
				pmt_pid: Pid(pid),
			})
			.collect(),
	};
	let mut out = Vec::new();
	section_packets(
		&mut out,
		Pid::PAT,
		&psi::encode_pat(&pat, VersionNumber::from_u8(version & 31).unwrap()).unwrap(),
		false,
	)
	.unwrap();
	for p in out.as_chunks_mut::<PACKET_SIZE>().0 {
		p[3] = (p[3] & 0xf0) | *cc;
		*cc = (*cc + 1) & 0x0f;
	}
	out
}

fn pmt_packets(pmt_pid: u16, program_number: u16, pcr_pid: Option<u16>, version: u8, cc: &mut u8) -> Vec<u8> {
	let pmt = Pmt {
		program_number,
		pcr_pid: pcr_pid.map(Pid),
		program_info: Vec::new(),
		streams: vec![Es {
			stream_type: 0x1b,
			pid: Pid(pcr_pid.unwrap_or(0x100)),
			descriptors: Vec::new(),
		}],
	};
	let mut out = Vec::new();
	section_packets(
		&mut out,
		Pid(pmt_pid),
		&psi::encode_pmt(&pmt, VersionNumber::from_u8(version & 31).unwrap()).unwrap(),
		false,
	)
	.unwrap();
	for p in out.as_chunks_mut::<PACKET_SIZE>().0 {
		p[3] = (p[3] & 0xf0) | *cc;
		*cc = (*cc + 1) & 0x0f;
	}
	out
}

fn compare_release_stream(seed: u64, stream: &[u8], declared: Option<Pid>, program: Option<u16>, immediate: bool) {
	let mut rng = Rng::new(seed);
	let mut ref_clock = RefClock::<u32>::default();
	let mut new_clock = release_clock::Clock::<u32>::default();
	let r_decl = ref_clock.declare(declared, program);
	let n_decl = new_clock.declare(declared, program);
	assert_eq!(err_tag(&r_decl), err_tag(&n_decl), "seed={seed} declare");
	if r_decl.is_err() {
		return;
	}
	let base = Instant::now();
	let mut pos = 0usize;
	let mut seq = 0u32;
	while pos < stream.len() {
		let max_pkts = ((stream.len() - pos) / PACKET_SIZE).max(1);
		let take_pkts = (1 + rng.usize(9)).min(max_pkts);
		let end = (pos + take_pkts * PACKET_SIZE).min(stream.len());
		let chunk = Bytes::copy_from_slice(&stream[pos..end]);
		pos = end;

		let arrived = base + Duration::from_millis(u64::from(seq) * 5);
		let read = arrived + Duration::from_millis(1);
		let keyframe = rng.usize(4) == 0;
		let after_loss = rng.usize(9) == 0;

		if rng.usize(10) == 0 {
			let r_loss = ref_clock.loss();
			let n_loss = new_clock.loss();
			assert_eq!(err_tag(&r_loss), err_tag(&n_loss), "seed={seed} loss at {seq}");
		}

		let id = seq;
		seq += 1;
		let make_in = || release_clock::Input {
			payload: chunk.clone(),
			keyframe,
			arrived,
			read,
			after_loss,
			attached: id,
		};
		let r_push = ref_clock.push(make_in());
		let n_push = new_clock.push(make_in());
		assert_eq!(err_tag(&r_push), err_tag(&n_push), "seed={seed} push at {seq}");

		loop {
			let r_next = ref_clock.next(immediate);
			let n_next = new_clock.next(immediate);
			assert_eq!(err_tag(&r_next), err_tag(&n_next), "seed={seed} next at {seq}");
			match (r_next, n_next) {
				(Ok(Some(r)), Ok(Some(n))) => {
					assert_eq!(timed_key(&r), timed_key(&n), "seed={seed} run at {seq}");
					let n_held: Vec<_> = new_clock.held().map(|(t, b)| (t, b.to_vec())).collect();
					assert_eq!(ref_clock.held(), n_held, "seed={seed} mid-drain held at {seq}");
					// A ready run means its whole read is timed, so a loss here belongs after that read.
					let r_est = ref_clock.estimate();
					let n_est = new_clock.estimate().map(|opt| opt.map(|(d, _)| d));
					assert_eq!(err_tag(&r_est), err_tag(&n_est), "seed={seed} mid-drain estimate err");
					if let (Ok(r), Ok(n)) = (r_est, n_est) {
						assert_eq!(r, n, "seed={seed} mid-drain estimate at {seq}");
					}
					if rng.usize(6) == 0 {
						let r_loss = ref_clock.loss();
						let n_loss = new_clock.loss();
						assert_eq!(
							err_tag(&r_loss),
							err_tag(&n_loss),
							"seed={seed} mid-drain loss at {seq}"
						);
					}
				}
				(Ok(None), Ok(None)) => break,
				(Err(_), Err(_)) => break,
				_ => panic!("seed={seed} next mismatch at {seq}"),
			}
		}

		assert_eq!(ref_clock.is_empty(), new_clock.is_empty(), "seed={seed} is_empty");
		assert_eq!(ref_clock.restarts(), new_clock.restarts(), "seed={seed} restarts");
		assert_eq!(ref_clock.has_rate(), new_clock.has_rate(), "seed={seed} has_rate");
		let r_est = ref_clock.estimate();
		let n_est = new_clock.estimate().map(|opt| opt.map(|(d, _)| d));
		assert_eq!(err_tag(&r_est), err_tag(&n_est), "seed={seed} estimate err");
		if let (Ok(r), Ok(n)) = (r_est, n_est) {
			assert_eq!(r, n, "seed={seed} estimate");
		}
		let n_held: Vec<_> = new_clock.held().map(|(t, b)| (t, b.to_vec())).collect();
		assert_eq!(ref_clock.held(), n_held, "seed={seed} held at {seq}");

		if rng.usize(12) == 0 {
			let r_ext = ref_clock.extrapolate();
			let n_ext = new_clock.extrapolate();
			assert_eq!(err_tag(&r_ext), err_tag(&n_ext), "seed={seed} extrapolate");
		}
	}

	if rng.usize(5) == 0 {
		assert_eq!(
			ref_clock.discard_unclocked(),
			new_clock.discard_unclocked(),
			"seed={seed} discard_unclocked"
		);
	}
	let r_fin = ref_clock.finish();
	let n_fin = new_clock.finish();
	assert_eq!(err_tag(&r_fin), err_tag(&n_fin), "seed={seed} finish");
	loop {
		let r_next = ref_clock.next(false);
		let n_next = new_clock.next(false);
		assert_eq!(err_tag(&r_next), err_tag(&n_next), "seed={seed} tail next");
		match (r_next, n_next) {
			(Ok(Some(r)), Ok(Some(n))) => assert_eq!(timed_key(&r), timed_key(&n), "seed={seed} tail run"),
			(Ok(None), Ok(None)) => break,
			(Err(_), Err(_)) => break,
			_ => panic!("seed={seed} tail mismatch"),
		}
	}
	assert_eq!(ref_clock.is_empty(), new_clock.is_empty(), "seed={seed} final is_empty");
}

#[test]
fn release_clock_matches_reference_over_seeded_inputs() {
	let mut cases = 0usize;
	// 1. Real captures with varied flags and chunkings.
	let captures: &[&[u8]] = &[
		include_bytes!("../fuzz/captures/kyrion_mpeg2av_ac3.ts"),
		include_bytes!("../fuzz/captures/kyrion_dirtystart.ts"),
		include_bytes!("../fuzz/captures/poc-avc.ts"),
		include_bytes!("../fuzz/captures/poc-hevc.ts"),
		include_bytes!("../fuzz/captures/ac3.ts"),
		include_bytes!("../fuzz/captures/opus_5_1.ts"),
	];
	for (ci, capture) in captures.iter().enumerate() {
		let aligned_len = (capture.len() / PACKET_SIZE) * PACKET_SIZE;
		let aligned = &capture[..aligned_len];
		for immediate in [false, true] {
			compare_release_stream(
				1000 + ci as u64 * 10 + u64::from(immediate),
				aligned,
				None,
				None,
				immediate,
			);
			cases += 1;
		}
	}

	// 2. Seeded synthetic streams: PCR wrap, discontinuities, PID switches, multi-program PATs,
	//    invalid PMT PIDs, corrupt packets, and truncated/bad-sync inputs.
	for seed in 0u64..160 {
		let mut rng = Rng::new(seed + 42);
		let mut stream = Vec::new();
		let mut pat_cc = 0u8;
		let mut pmt_cc = 0u8;
		let mut pat_ver = 0u8;
		let mut pmt_ver = 0u8;
		let mut pmt_pid = 0x100u16;
		let mut pcr_pid = 0x101u16;
		// Start near PCR_WRAP half the time to force 42-bit wrap.
		let mut pcr_ticks = if seed % 2 == 0 {
			PCR_WRAP - 540_000
		} else {
			rng.next() % PCR_WRAP
		};

		let declared = match seed % 5 {
			0 => Some(Pid(pcr_pid)),
			1 => Some(Pid::PAT),  // invalid PCR PID error
			2 => Some(Pid::NULL), // invalid PCR PID error
			_ => None,
		};
		let program = if seed % 4 == 0 { Some(1) } else { None };
		let immediate = seed % 3 == 0;

		let steps = 8 + rng.usize(40);
		for step in 0..steps {
			if step == 0 || rng.usize(8) == 0 {
				if rng.usize(16) == 0 {
					// Invalid PMT PID mid-stream or at start.
					pat_ver = (pat_ver + 1) & 31;
					let bad = if rng.usize(2) == 0 { 0 } else { 0x1fff };
					stream.extend(pat_packets(pat_ver, &mut pat_cc, &[(1, bad)]));
				} else {
					if step > 0 && rng.usize(4) == 0 {
						pmt_pid = if pmt_pid == 0x100 { 0x102 } else { 0x100 };
						pat_ver = (pat_ver + 1) & 31;
					}
					stream.extend(pat_packets(pat_ver, &mut pat_cc, &[(0, 16), (1, pmt_pid), (2, 0x200)]));
				}
			}
			if step == 0 || rng.usize(8) == 0 {
				if step > 0 && rng.usize(5) == 0 {
					pcr_pid = if pcr_pid == 0x101 { 0x103 } else { 0x101 };
					pmt_ver = (pmt_ver + 1) & 31;
				}
				stream.extend(pmt_packets(pmt_pid, 1, Some(pcr_pid), pmt_ver, &mut pmt_cc));
			}
			// Nulls between PCRs.
			for _ in 0..rng.usize(4) {
				stream.extend_from_slice(&NULL_PACKET);
			}
			// PCR packet: normal advance, wrap, discontinuity, backward jump, or TEI corrupt.
			let kind = rng.usize(12);
			let delta = match kind {
				0 => 0,                  // repeated PCR
				1 => 27_000_000 * 12,    // large forward jump (splice)
				2 => PCR_WRAP - 540_000, // backward step (restart)
				_ => 270_000 + rng.next() % 1_080_000,
			};
			pcr_ticks = (pcr_ticks + delta) % PCR_WRAP;
			let mut pkt = adaptation_packet(Pid(pcr_pid), Some(pcr_ticks));
			if kind == 3 {
				pkt[5] |= 0x80; // discontinuity_indicator
			}
			if kind == 4 {
				pkt[1] |= 0x80; // TEI corrupt
			}
			stream.extend_from_slice(&pkt);
		}
		// Occasionally append a bad sync byte or trailing byte to test InvalidObject parity.
		if seed % 11 == 0 && !stream.is_empty() {
			let at = rng.usize(stream.len() / PACKET_SIZE) * PACKET_SIZE;
			stream[at] = 0x00;
		} else if seed % 13 == 0 {
			stream.push(0x47);
		}
		compare_release_stream(seed, &stream, declared, program, immediate);
		cases += 1;
	}

	// 3. Dense PCRs, so reads hold as many cuts as the run queue has room for and end on one.
	for seed in 0u64..256 {
		let mut rng = Rng::new(seed + 7_000);
		let mut stream = Vec::new();
		let mut ticks = rng.next() % PCR_WRAP;
		for _ in 0..40 + rng.usize(80) {
			if rng.usize(3) == 0 {
				stream.extend_from_slice(&NULL_PACKET);
			} else {
				ticks = (ticks + 270_000) % PCR_WRAP;
				stream.extend_from_slice(&adaptation_packet(Pid(0x101), Some(ticks)));
			}
		}
		compare_release_stream(seed + 2_000, &stream, Some(Pid(0x101)), None, seed % 2 == 0);
		cases += 1;
	}
	assert!(
		cases >= 420,
		"expected >= 420 release_clock differential cases, ran {cases}"
	);
}

// ---------------------------------------------------------------------------
// Pre-port Rust reference implementation of `step::Steps`
// ---------------------------------------------------------------------------

mod ref_step {
	use std::borrow::Cow;
	use std::collections::HashMap;
	use std::time::Duration;

	use rustc_hash::{FxHashMap, FxHashSet};

	use crate::Pid;
	use crate::clock::ProgramClock;
	use crate::demux::{self, Cursor, Demux};
	use crate::engine::{Ballot, Motion, Outcome, Vote};
	use crate::error::Result;
	use crate::health::{Continuation, PTS_LIMIT};
	use crate::packet::{Listing, PatReader, PmtReader, adaptation_valid, discontinuity_indicator, pcr};
	use crate::pes::STAGING_BYTES_MAX;
	use crate::psi::{Pat, PatUpdate, PesStart, Pmt};
	use crate::step::{Routes, Step, Verdict};

	enum Association {
		Unchanged,
		Follow(Pid),
		Restart(Step),
		Invalid,
	}

	fn now(routes: &Routes<'_>, demux: &Demux) -> Option<u64> {
		demux.clock(routes.pcr_pid?).map(ProgramClock::elapsed)
	}

	fn association(routes: &Routes<'_>, pat: &Pat) -> Association {
		match crate::packet::select(routes.program, pat) {
			Ok(Some((entry, _))) => {
				let (tsid, prog) = (pat.transport_stream_id, entry.program_number);
				if routes.identity.is_some_and(|id| id != (tsid, prog)) {
					Association::Restart(Step::Identity {
						transport_stream_id: tsid,
						program_number: prog,
					})
				} else {
					Association::Follow(entry.pmt_pid)
				}
			}
			Ok(None) => Association::Unchanged,
			Err(_) => Association::Invalid,
		}
	}

	#[derive(Clone, Copy)]
	struct Seen {
		ticks: u64,
		at: Option<u64>,
	}

	#[derive(Default)]
	enum Begun {
		#[default]
		Kept,
		Dropped,
		Held(Vec<u8>),
	}

	#[derive(Clone, Default)]
	struct Headers(FxHashMap<Pid, Vec<u8>>);

	impl Headers {
		fn read(&self, pid: Pid, pkt: &[u8; 188], continuation: Continuation) -> (Begun, Option<u64>) {
			use crate::engine::Fragment;
			let begun = self.0.get(&pid);
			let header = match (
				crate::engine::fragment(pkt, continuation.chain(), begun.is_some()),
				begun,
			) {
				(Fragment::Keep, _) => return (Begun::Kept, None),
				(Fragment::Start(at), _) => Cow::Borrowed(pkt.get(at..).unwrap_or_default()),
				(Fragment::Join(at), Some(begun)) => Cow::Owned([begun, pkt.get(at..).unwrap_or_default()].concat()),
				(Fragment::Drop | Fragment::Join(_), _) => return (Begun::Dropped, None),
			};
			match PesStart::header_len(&header) {
				Ok(len) if header.len() < len => (Begun::Held(header.into_owned()), None),
				Ok(_) => match PesStart::parse(&header) {
					Ok(PesStart {
						pts: Some(pts), dts, ..
					}) => (Begun::Dropped, Some(dts.unwrap_or(pts))),
					_ => (Begun::Dropped, None),
				},
				Err(_) => (Begun::Dropped, None),
			}
		}

		fn apply(&mut self, pid: Pid, begun: Begun) {
			match begun {
				Begun::Kept => {}
				Begun::Dropped => {
					self.0.remove(&pid);
				}
				Begun::Held(header) => {
					self.0.insert(pid, header);
				}
			}
		}
	}

	#[derive(Default)]
	struct Marks {
		flagged: bool,
		pcr: Option<u64>,
		pes: Option<u64>,
		begun: Begun,
	}

	impl Marks {
		fn read(packet: &demux::Ahead, pcr_pid: Option<Pid>, timed: bool, headers: &Headers) -> Self {
			let mut marks = Self::default();
			let pkt = packet.pkt;
			let pid = Pid::of(pkt);
			if timed {
				(marks.begun, marks.pes) = headers.read(pid, pkt, packet.continuation);
			}
			if pcr_pid == Some(pid) && pkt[1] & 0x80 == 0 && adaptation_valid(pkt) {
				marks.flagged = discontinuity_indicator(pkt);
				marks.pcr = pcr(pkt);
			}
			marks
		}
	}

	fn matching(old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) -> FxHashMap<Pid, Pid> {
		let removed: Vec<_> = old
			.iter()
			.filter(|(pid, listing)| new.get(pid) != Some(listing))
			.collect();
		let added: Vec<_> = new
			.iter()
			.filter(|(pid, listing)| old.get(pid) != Some(listing))
			.collect();
		new.iter()
			.filter_map(|(pid, listing)| {
				if old.get(pid) == Some(listing) {
					return Some((*pid, *pid));
				}
				let mut candidates = removed.iter().filter(|(_, entry)| *entry == listing);
				let (from, _) = candidates.next()?;
				(candidates.next().is_none() && added.iter().filter(|(_, entry)| *entry == listing).count() == 1)
					.then_some((*pid, **from))
			})
			.collect()
	}

	struct Remap {
		listed: HashMap<Pid, Listing>,
		origins: FxHashMap<Pid, Pid>,
	}

	struct Ahead {
		at: u64,
		ballot: Ballot,
		pids: FxHashSet<Pid>,
		heard: FxHashSet<Pid>,
		headers: Headers,
		cursor: Cursor,
		pat: Option<PatReader>,
		pmt: Option<(Pid, PmtReader)>,
		remap: Option<Remap>,
		clock_pid: Option<Pid>,
		confirmed: Option<Step>,
	}

	enum Scan {
		Hold,
		Route(u64),
		Restart(Step),
	}

	#[derive(Default)]
	pub struct RefSteps {
		last_pcr: Option<u64>,
		pids: FxHashMap<Pid, Seen>,
		cleared: u64,
		ahead: Option<Ahead>,
		headers: Headers,
	}

	impl RefSteps {
		pub fn judge(&mut self, demux: &Demux, routes: &Routes) -> Result<Verdict> {
			let Some((packet, cursor)) = demux.front() else {
				return Ok(Verdict::Route);
			};
			let at = packet.offset;
			let pid = Pid::of(packet.pkt);
			if pid == Pid::PAT
				&& self.ahead.is_none()
				&& let Some(PatUpdate::Changed(pat)) =
					demux.pat_reader()?.read(packet.pkt, packet.continuation, &mut 0)?
				&& let Association::Restart(step) = association(routes, &pat)
			{
				return Ok(Verdict::Restart(step));
			}
			let marks = Marks::read(&packet, routes.pcr_pid, (routes.timed)(pid), &self.headers);
			if routes.pcr_pid.is_none() {
				self.last_pcr = None;
			}
			if self.ahead.is_none() && at >= self.cleared {
				self.ahead = self.trigger(at, pid, &marks, routes, demux, cursor)?;
			}
			let Some(ahead) = &mut self.ahead else {
				self.observe(pid, marks, now(routes, demux));
				return Ok(Verdict::Route);
			};
			if let Some(step) = ahead.confirmed {
				return Ok(Verdict::Restart(step));
			}
			match ahead.scan(demux, routes, self.last_pcr, &self.pids) {
				Err(error) => {
					self.ahead = None;
					Err(error)
				}
				Ok(Scan::Restart(step)) => {
					ahead.confirmed = Some(step);
					Ok(Verdict::Restart(step))
				}
				Ok(Scan::Route(cleared)) => {
					self.cleared = cleared;
					self.ahead = None;
					self.observe(pid, marks, now(routes, demux));
					Ok(Verdict::Route)
				}
				Ok(Scan::Hold) => Ok(Verdict::Hold),
			}
		}

		pub fn settle(&mut self) -> bool {
			if self.ahead.as_ref().is_some_and(|ahead| ahead.confirmed.is_none()) {
				self.ahead = None;
				self.cleared = u64::MAX;
				return true;
			}
			false
		}

		pub fn revise(&mut self, old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) {
			if old != new {
				let previous = std::mem::take(&mut self.pids);
				self.pids = matching(old, new)
					.into_iter()
					.filter_map(|(to, from)| Some((to, *previous.get(&from)?)))
					.collect();
				self.headers
					.0
					.retain(|pid, _| old.get(pid).is_some_and(|entry| new.get(pid) == Some(entry)));
			}
		}

		fn trigger(
			&self,
			at: u64,
			pid: Pid,
			marks: &Marks,
			routes: &Routes,
			demux: &Demux,
			cursor: Cursor,
		) -> Result<Option<Ahead>> {
			let last_pcr = self.last_pcr;
			let pes = self.pids.get(&pid).map(|last| last.ticks).zip(marks.pes);
			let Some(change) = crate::engine::trigger(marks.flagged, last_pcr, marks.pcr, pes) else {
				return Ok(None);
			};
			let mut pids: FxHashSet<Pid> = self
				.pids
				.iter()
				.filter(|(pid, seen)| {
					(routes.timed)(**pid) && crate::engine::cadenced(seen.at, now(routes, demux), PTS_LIMIT)
				})
				.map(|(pid, _)| *pid)
				.collect();
			if marks.pes.is_some() && self.pids.contains_key(&pid) {
				pids.insert(pid);
			}
			let pmt = match routes.pmt_pid {
				Some(pid) => Some((pid, demux.pmt_reader(pid)?)),
				None => None,
			};
			Ok(Some(Ahead {
				at,
				ballot: Ballot {
					change,
					need_pcr: !matches!(change, Motion::Flagged),
					since: None,
					back: None,
				},
				pids,
				heard: FxHashSet::default(),
				headers: self.headers.clone(),
				cursor,
				pat: None,
				pmt,
				remap: None,
				clock_pid: routes.pcr_pid,
				confirmed: None,
			}))
		}

		fn observe(&mut self, pid: Pid, marks: Marks, now: Option<u64>) {
			if let Some(value) = marks.pcr {
				self.last_pcr = Some(value);
			}
			if let Some(ticks) = marks.pes {
				self.pids.insert(pid, Seen { ticks, at: now });
			}
			self.headers.apply(pid, marks.begun);
		}
	}

	impl Ahead {
		fn scan(
			&mut self,
			demux: &Demux,
			routes: &Routes,
			last_pcr: Option<u64>,
			pids: &FxHashMap<Pid, Seen>,
		) -> Result<Scan> {
			loop {
				if !crate::engine::in_budget(self.at, self.cursor.at, STAGING_BYTES_MAX as u64) {
					return Ok(Scan::Route(self.cursor.at));
				}
				let Some(packet) = demux.peek(&mut self.cursor)? else {
					return Ok(Scan::Hold);
				};
				let (at, pkt) = (packet.offset, packet.pkt);
				let end = self.cursor.at;
				let pid = Pid::of(pkt);
				if pid == Pid::PAT {
					let reader = match &mut self.pat {
						Some(reader) => reader,
						None => self.pat.insert(demux.pat_reader()?),
					};
					if let Some(PatUpdate::Changed(pat)) = reader.read(pkt, packet.continuation, &mut 0)? {
						match association(routes, &pat) {
							Association::Restart(_) | Association::Invalid => return Ok(Scan::Route(at)),
							Association::Follow(pmt_pid)
								if self.pmt.as_ref().is_none_or(|(pid, _)| *pid != pmt_pid) =>
							{
								self.pmt = Some((pmt_pid, PmtReader::default()));
							}
							Association::Unchanged | Association::Follow(_) => {}
						}
					}
				}
				let source = match &self.remap {
					Some(remap) => remap.origins.get(&pid).copied(),
					None => Some(pid),
				};
				let marks = Marks::read(&packet, self.clock_pid, source.is_some_and(routes.timed), &self.headers);
				let pes = source.and_then(|pid| {
					let last = pids.get(&pid)?;
					let value = marks.pes?;
					(!self.heard.contains(&pid)).then_some((pid, (last.ticks, value)))
				});
				match crate::engine::vote(
					self.ballot,
					marks.flagged,
					last_pcr,
					marks.pcr,
					pes.map(|(_, times)| times),
					PTS_LIMIT,
				) {
					Vote::Reject => return Ok(Scan::Route(end)),
					Vote::Timeout => return Ok(self.verdict(end, true)),
					Vote::Continue(next) => self.ballot = next,
				}
				if let Some((pid, _)) = pes {
					self.heard.insert(pid);
					self.pids.remove(&pid);
				}
				self.headers.apply(pid, marks.begun);
				if let Some((pmt_pid, reader)) = &mut self.pmt
					&& *pmt_pid == pid
				{
					for pmt in reader.read(pkt, packet.continuation, &mut 0)? {
						if pmt.matches(routes.program) {
							let Some(next) = crate::engine::revised(
								self.ballot,
								pmt.pcr_pid != self.clock_pid,
								pmt.pcr_pid.is_some(),
							) else {
								return Ok(Scan::Route(end));
							};
							self.ballot = next;
							self.revise(&pmt, routes)?;
						}
					}
				}
				match self.verdict(end, false) {
					Scan::Hold => {}
					decision => return Ok(decision),
				}
			}
		}

		fn revise(&mut self, pmt: &Pmt, routes: &Routes) -> Result<()> {
			self.clock_pid = pmt.pcr_pid;
			let new = Listing::table(pmt);
			let old = self.remap.as_ref().map_or(routes.listed, |remap| &remap.listed);
			if *old == new {
				return Ok(());
			}
			for (pid, _) in old.iter().filter(|(pid, listing)| new.get(pid) != Some(listing)) {
				self.cursor.restart(*pid)?;
			}
			let mut origins = matching(old, &new);
			self.headers.0.retain(|pid, _| origins.get(pid) == Some(pid));
			if let Some(previous) = &self.remap {
				origins.retain(|_, origin| {
					let Some(pid) = previous.origins.get(origin) else {
						return false;
					};
					*origin = *pid;
					true
				});
			}
			let remaining: FxHashSet<_> = origins.values().copied().collect();
			self.pids.retain(|pid| remaining.contains(pid));
			self.remap = Some(Remap { listed: new, origins });
			Ok(())
		}

		fn verdict(&self, end: u64, timeout: bool) -> Scan {
			match crate::engine::verdict(self.ballot, timeout, !self.heard.is_empty(), !self.pids.is_empty()) {
				Outcome::Wait => Scan::Hold,
				Outcome::Route => Scan::Route(end),
				Outcome::Rewind(ns, flagged) => Scan::Restart(Step::Rewind {
					by: Duration::from_nanos(ns),
					flagged,
				}),
				Outcome::Leap(ns) => Scan::Restart(Step::Leap {
					by: Duration::from_nanos(ns),
				}),
			}
		}
	}
}

fn compare_step_stream(seed: u64, stream: &[u8], chunk_sizes: &[usize]) {
	use crate::demux::Demux;
	use crate::packet::Listing;
	use crate::psi::PatUpdate;
	use crate::step::{Routes, Steps, Verdict};
	use std::collections::HashMap;

	let now = Instant::now();
	let run = |use_new: bool| {
		let mut demux = Demux::new(true);
		let mut new_steps = Steps::default();
		let mut old_steps = ref_step::RefSteps::default();
		let mut identity: Option<(u16, u16)> = None;
		let mut pmt_pid: Option<Pid> = None;
		let mut pcr_pid: Option<Pid> = None;
		let mut listed: HashMap<Pid, Listing> = HashMap::new();
		let mut events: Vec<(u64, Verdict)> = Vec::new();

		let mut pos = 0usize;
		let mut ci = 0usize;
		loop {
			if pos < stream.len() {
				let step = chunk_sizes[ci % chunk_sizes.len()].max(1);
				ci += 1;
				let end = (pos + step).min(stream.len());
				demux.push(&stream[pos..end], now.into());
				pos = end;
			} else {
				let settled = if use_new {
					new_steps.settle()
				} else {
					old_steps.settle()
				};
				if !settled {
					break;
				}
			}
			loop {
				let timed = |pid: Pid| listed.get(&pid).is_some_and(|l| !l.sections);
				let mut routes = Routes::new(&listed, &timed);
				routes.pcr_pid = pcr_pid;
				routes.identity = identity;
				routes.pmt_pid = pmt_pid;
				routes.program = identity.map(|(_, number)| number);
				let verdict = if use_new {
					new_steps.judge(&demux, &routes).unwrap()
				} else {
					old_steps.judge(&demux, &routes).unwrap()
				};
				match verdict {
					Verdict::Hold => {
						events.push((u64::MAX, verdict));
						break;
					}
					Verdict::Restart(step) => {
						events.push((u64::MAX - 1, Verdict::Restart(step)));
						new_steps = Steps::default();
						old_steps = ref_step::RefSteps::default();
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
						events.push((packet.offset, Verdict::Route));
						if let Some(PatUpdate::Changed(pat)) = &packet.pat
							&& let Some(entry) = pat.programs.iter().find(|e| e.program_number != 0)
						{
							identity = Some((pat.transport_stream_id, entry.program_number));
							pmt_pid = Some(entry.pmt_pid);
						}
						for pmt in packet.pmts {
							let next_listed = Listing::table(pmt);
							if use_new {
								new_steps.revise(&listed, &next_listed);
							} else {
								old_steps.revise(&listed, &next_listed);
							}
							listed = next_listed;
							pcr_pid = pmt.pcr_pid;
						}
					}
				}
			}
			demux.drain();
		}
		events
	};
	let expected = run(false);
	let got = run(true);
	assert_eq!(got, expected, "step differential mismatch on seed {seed}");
}

fn make_pes_packets(
	cc: &mut u8,
	pid: u16,
	pts: u64,
	dts: Option<u64>,
	split_at: Option<usize>,
	repeat_second: bool,
) -> Vec<u8> {
	let mut pes = if let Some(dts) = dts {
		let mut b = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0xc0, 10];
		b.extend_from_slice(&[
			0x31 | ((pts >> 29) & 0x0e) as u8,
			(pts >> 22) as u8,
			0x01 | ((pts >> 14) & 0xfe) as u8,
			(pts >> 7) as u8,
			0x01 | ((pts << 1) & 0xfe) as u8,
			0x11 | ((dts >> 29) & 0x0e) as u8,
			(dts >> 22) as u8,
			0x01 | ((dts >> 14) & 0xfe) as u8,
			(dts >> 7) as u8,
			0x01 | ((dts << 1) & 0xfe) as u8,
		]);
		b
	} else {
		let mut b = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
		b.extend_from_slice(&[
			0x21 | ((pts >> 29) & 0x0e) as u8,
			(pts >> 22) as u8,
			0x01 | ((pts >> 14) & 0xfe) as u8,
			(pts >> 7) as u8,
			0x01 | ((pts << 1) & 0xfe) as u8,
		]);
		b
	};
	pes.extend_from_slice(&[0x55; 24]);
	let pack = |cc: &mut u8, start: bool, payload: &[u8]| {
		let mut pkt = [0xff; PACKET_SIZE];
		pkt[..3].copy_from_slice(&[0x47, u8::from(start) << 6 | (pid >> 8) as u8, pid as u8]);
		pkt[3] = 0x30 | *cc;
		pkt[4] = (183 - payload.len()) as u8;
		pkt[5] = 0x00;
		pkt[PACKET_SIZE - payload.len()..].copy_from_slice(payload);
		*cc = (*cc + 1) & 0x0f;
		pkt
	};
	let mut out = Vec::new();
	if let Some(at) = split_at.filter(|&at| at > 0 && at < pes.len()) {
		out.extend_from_slice(&pack(cc, true, &pes[..at]));
		let second = pack(cc, false, &pes[at..]);
		out.extend_from_slice(&second);
		if repeat_second {
			out.extend_from_slice(&second);
		}
	} else {
		out.extend_from_slice(&pack(cc, true, &pes));
	}
	out
}

#[test]
fn step_matches_reference_across_seeded_and_captured_streams() {
	let captures: [&[u8]; 6] = [
		include_bytes!("../fuzz/captures/kyrion_mpeg2av_ac3.ts"),
		include_bytes!("../fuzz/captures/kyrion_dirtystart.ts"),
		include_bytes!("../fuzz/captures/poc-avc.ts"),
		include_bytes!("../fuzz/captures/poc-hevc.ts"),
		include_bytes!("../fuzz/captures/ac3.ts"),
		include_bytes!("../fuzz/captures/opus_5_1.ts"),
	];
	let mut cases = 0usize;
	// 1. Real captures looped 2x (forces rewind restarts) across varied chunk sizes.
	for (ci, cap) in captures.iter().enumerate() {
		let looped = cap.repeat(2);
		for &(seed_off, chunks) in &[
			(0u64, &[7 * 188][..]),
			(1, &[188, 376, 564][..]),
			(2, &[97, 251, 503][..]),
		] {
			compare_step_stream(10_000 + ci as u64 * 10 + seed_off, &looped, chunks);
			cases += 1;
		}
	}

	// 2. Seeded synthetic streams: flagged & unflagged rewinds, >10s leaps, PCR/PTS wrap,
	//    PAT identity switches, PMT PID remaps during lookahead, split & repeated PES headers,
	//    corrupt packets, and junk bytes forcing resync.
	const PTS_WRAP: u64 = 1 << 33;
	for seed in 0u64..150 {
		let mut rng = Rng::new(seed + 777);
		let mut stream = Vec::new();
		let mut pat_cc = 0u8;
		let mut pmt_cc = 0u8;
		let mut vid_cc = 0u8;
		let mut aud_cc = 0u8;
		let mut tsid = 1u16;
		let prog = 1u16;
		let mut pat_ver = 0u8;
		let mut pmt_ver = 0u8;
		let pmt_pid = 0x100u16;
		let mut vid_pid = 0x101u16;
		let mut aud_pid = 0x102u16;
		let mut pcr_pid = vid_pid;
		let mut pcr_ticks = if seed % 2 == 0 {
			PCR_WRAP - 1_080_000
		} else {
			27_000_000 + rng.next() % (PCR_WRAP / 2)
		};

		let write_tables = |stream: &mut Vec<u8>,
		                    tsid: u16,
		                    prog: u16,
		                    pat_ver: u8,
		                    pat_cc: &mut u8,
		                    pmt_ver: u8,
		                    pmt_cc: &mut u8,
		                    pcr_pid: u16,
		                    vid_pid: u16,
		                    aud_pid: u16| {
			let pat = Pat {
				transport_stream_id: tsid,
				programs: vec![Association {
					program_number: prog,
					pmt_pid: Pid(pmt_pid),
				}],
			};
			let sec = psi::encode_pat(&pat, VersionNumber::from_u8(pat_ver & 31).unwrap()).unwrap();
			let start = stream.len();
			section_packets(stream, Pid::PAT, &sec, false).unwrap();
			for p in stream[start..].as_chunks_mut::<PACKET_SIZE>().0 {
				p[3] = (p[3] & 0xf0) | (*pat_cc & 0x0f);
				*pat_cc = (*pat_cc + 1) & 0x0f;
			}
			let pmt = Pmt {
				program_number: prog,
				pcr_pid: Some(Pid(pcr_pid)),
				program_info: Vec::new(),
				streams: vec![
					Es {
						stream_type: 0x1b,
						pid: Pid(vid_pid),
						descriptors: Vec::new(),
					},
					Es {
						stream_type: 0x0f,
						pid: Pid(aud_pid),
						descriptors: Vec::new(),
					},
				],
			};
			let psec = psi::encode_pmt(&pmt, VersionNumber::from_u8(pmt_ver & 31).unwrap()).unwrap();
			let start = stream.len();
			section_packets(stream, Pid(pmt_pid), &psec, false).unwrap();
			for p in stream[start..].as_chunks_mut::<PACKET_SIZE>().0 {
				p[3] = (p[3] & 0xf0) | (*pmt_cc & 0x0f);
				*pmt_cc = (*pmt_cc + 1) & 0x0f;
			}
		};

		write_tables(
			&mut stream,
			tsid,
			prog,
			pat_ver,
			&mut pat_cc,
			pmt_ver,
			&mut pmt_cc,
			pcr_pid,
			vid_pid,
			aud_pid,
		);

		let frames = 16 + rng.usize(36);
		let event_at = 6 + rng.usize(frames - 8);
		let event_kind = seed % 8;
		for f in 0..frames {
			let mut disc = false;
			if f == event_at {
				match event_kind {
					0 => {
						// Unflagged rewind across all clocks.
						pcr_ticks = (pcr_ticks + PCR_WRAP - 27_000_000 * 5) % PCR_WRAP;
					}
					1 => {
						// Flagged rewind.
						pcr_ticks = (pcr_ticks + PCR_WRAP - 27_000_000 * 3) % PCR_WRAP;
						disc = true;
					}
					2 => {
						// Unflagged forward leap (> 10s).
						pcr_ticks = (pcr_ticks + 27_000_000 * 15) % PCR_WRAP;
					}
					3 => {
						// Flagged forward leap (should splice, not restart).
						pcr_ticks = (pcr_ticks + 27_000_000 * 15) % PCR_WRAP;
						disc = true;
					}
					4 => {
						// PAT identity switch (new transport_stream_id).
						tsid = tsid.wrapping_add(1);
						pat_ver = (pat_ver + 1) & 31;
						write_tables(
							&mut stream,
							tsid,
							prog,
							pat_ver,
							&mut pat_cc,
							pmt_ver,
							&mut pmt_cc,
							pcr_pid,
							vid_pid,
							aud_pid,
						);
					}
					5 => {
						// Unflagged rewind + PMT PID remap during lookahead.
						pcr_ticks = (pcr_ticks + PCR_WRAP - 27_000_000 * 4) % PCR_WRAP;
						vid_pid = if vid_pid == 0x101 { 0x111 } else { 0x101 };
						aud_pid = if aud_pid == 0x102 { 0x112 } else { 0x102 };
						pcr_pid = vid_pid;
						pmt_ver = (pmt_ver + 1) & 31;
					}
					6 => {
						// Lone PCR glitch (streams keep advancing -> must NOT restart).
						let glitch = (pcr_ticks + PCR_WRAP - 27_000_000 * 5) % PCR_WRAP;
						stream.extend_from_slice(&adaptation_packet(Pid(pcr_pid), Some(glitch)));
					}
					_ => {
						// Junk bytes forcing resync right before unflagged rewind.
						stream.extend_from_slice(&[0x00, 0x11, 0x22, 0x33, 0x44]);
						pcr_ticks = (pcr_ticks + PCR_WRAP - 27_000_000 * 4) % PCR_WRAP;
					}
				}
			} else {
				pcr_ticks = (pcr_ticks + 1_080_000) % PCR_WRAP; // 40 ms
			}

			let mut pcr_pkt = adaptation_packet(Pid(pcr_pid), Some(pcr_ticks));
			if disc {
				pcr_pkt[5] |= 0x80;
			}
			stream.extend_from_slice(&pcr_pkt);

			if f == event_at && event_kind == 5 {
				write_tables(
					&mut stream,
					tsid,
					prog,
					pat_ver,
					&mut pat_cc,
					pmt_ver,
					&mut pmt_cc,
					pcr_pid,
					vid_pid,
					aud_pid,
				);
			}

			let pts = (pcr_ticks / 300 + 9_000) % PTS_WRAP;
			let dts = if rng.usize(3) == 0 {
				Some((pts + PTS_WRAP - 1_800) % PTS_WRAP)
			} else {
				None
			};
			let split = if rng.usize(3) == 0 {
				Some(6 + rng.usize(7))
			} else {
				None
			};
			let repeat = split.is_some() && rng.usize(4) == 0;
			stream.extend(make_pes_packets(&mut vid_cc, vid_pid, pts, dts, split, repeat));
			if f % 2 == 0 {
				stream.extend(make_pes_packets(&mut aud_cc, aud_pid, pts, None, None, false));
			}
			if rng.usize(10) == 0 {
				// Periodic table repetition.
				write_tables(
					&mut stream,
					tsid,
					prog,
					pat_ver,
					&mut pat_cc,
					pmt_ver,
					&mut pmt_cc,
					pcr_pid,
					vid_pid,
					aud_pid,
				);
			}
		}
		let chunk_size = [188usize, 3 * 188, 7 * 188, 250][rng.usize(4)];
		compare_step_stream(seed, &stream, &[chunk_size]);
		cases += 1;
	}
	assert!(cases >= 165, "expected >= 165 step differential cases, ran {cases}");
}

// ---------------------------------------------------------------------------
// Pre-port Rust reference implementation of `schedule::Psi` & `Slot::layout`
// ---------------------------------------------------------------------------

mod ref_schedule {
	use std::collections::{BTreeMap, VecDeque};

	use crate::Pid;
	use crate::engine;
	use crate::health::Continuation;
	use crate::packet::{PACKET_SIZE, PmtReader, TsPacket};
	use crate::psi::HOLD;
	use crate::schedule::Error;

	fn pid(packet: &[u8]) -> Pid {
		match packet {
			&[_, high, low, ..] => Pid::field([high, low]),
			_ => Pid::NULL,
		}
	}

	fn aligned(packets: &[u8]) -> Result<(), Error> {
		let (packets, tail) = packets.as_chunks::<PACKET_SIZE>();
		if !tail.is_empty()
			|| packets
				.iter()
				.any(|p| p[0] != 0x47 || !crate::packet::adaptation_valid(p))
		{
			return Err(Error::Packets);
		}
		Ok(())
	}

	pub struct RefPsi {
		pub pids: Vec<u16>,
		pub holds: Vec<(u64, u32, u16)>,
	}

	impl RefPsi {
		pub fn parse(packets: &[u8]) -> Result<Self, Error> {
			aligned(packets)?;
			let mut pids: Vec<Pid> = Vec::new();
			let mut readers: BTreeMap<Pid, PmtReader> = BTreeMap::new();
			let mut holds = Vec::new();
			for packet in packets.as_chunks::<PACKET_SIZE>().0 {
				let pid = pid(packet);
				if !pids.contains(&pid) {
					pids.push(pid);
				}
				let reader = readers.entry(pid).or_default();
				let pmts = reader.read(packet, Continuation::Contiguous, &mut 0);
				for pmt in pmts.map_err(|_| Error::OutOfMemory)? {
					for es in pmt.streams.iter().filter(|es| es.hold() > HOLD) {
						holds.push((es.hold().as_secs(), es.hold().subsec_nanos(), es.pid.as_u16()));
					}
				}
			}
			if pids.is_empty() {
				return Err(Error::Packets);
			}
			Ok(Self {
				pids: pids.into_iter().map(Pid::as_u16).collect(),
				holds,
			})
		}

		pub fn check_break(&self, packets: &[u8]) -> Result<(), Error> {
			aligned(packets)?;
			let mut whole = packets.as_chunks::<PACKET_SIZE>().0.iter();
			if packets.is_empty() || whole.any(|packet| !self.pids.contains(&pid(packet).as_u16())) {
				return Err(Error::Packets);
			}
			Ok(())
		}
	}

	/// Pre-port Rust reference for `Slot::layout` (padded and unpadded).
	pub fn layout<T: Clone>(
		slot: &crate::schedule::Slot<T>,
		clock: &TsPacket,
		null: &TsPacket,
	) -> (Vec<u8>, VecDeque<(usize, Vec<T>)>) {
		let packets_bytes = &slot.packets;
		let positions = slot.positions_for_test();
		let clocked = slot.clocked;
		let nulls = slot.nulls;
		let system = slot.system_for_test();
		let completions = slot.completions_for_test();
		let packets = packets_bytes.as_chunks::<PACKET_SIZE>().0;
		let count = usize::from(!clocked)
			.saturating_add(packets.len())
			.saturating_add(nulls);
		let finish = |positions: &[usize], completions: Vec<(usize, Vec<T>)>| {
			let mut completions: Vec<_> = completions
				.into_iter()
				.map(|(packet, completions)| {
					let through = positions.get(packet).map_or(count, |at| at.saturating_add(1));
					(through, completions)
				})
				.collect();
			completions.sort_unstable_by_key(|(through, _)| *through);
			VecDeque::from(completions)
		};
		if let Some(positions) = positions {
			let mut out = Vec::with_capacity(count.saturating_mul(PACKET_SIZE));
			if !clocked {
				out.extend_from_slice(clock);
			}
			for (&position, packet) in positions.iter().zip(packets) {
				while out.len() / PACKET_SIZE < position {
					out.extend_from_slice(null);
				}
				out.extend_from_slice(packet);
			}
			while out.len() / PACKET_SIZE < count {
				out.extend_from_slice(null);
			}
			return (out, finish(positions, completions));
		}
		let mut order = vec![0; packets.len().saturating_add(nulls)];
		let mut lanes = vec![engine::Turns::new(); packets.len().saturating_add(2)];
		let mut links = vec![0; packets.len()];
		engine::arrange(
			packets_bytes,
			pid(clock).as_u16(),
			system,
			&mut links,
			&mut lanes,
			&mut order,
		);
		let mut out = Vec::with_capacity(count.saturating_mul(PACKET_SIZE));
		let mut pos = vec![0; if completions.is_empty() { 0 } else { packets.len() }];
		out.extend_from_slice(clock);
		for (at, &packet) in (1..).zip(&order) {
			match packets.get(packet) {
				Some(bytes) => {
					if let Some(position) = pos.get_mut(packet) {
						*position = at;
					}
					out.extend_from_slice(bytes);
				}
				None => out.extend_from_slice(null),
			}
		}
		(out, finish(&pos, completions))
	}
}

#[test]
fn schedule_matches_reference_over_seeded_inputs() {
	use crate::descriptor::Descriptor;
	use crate::schedule::{Buffer, PACKET, Psi, Schedule, Si, Tables, Timing, Unit, slot};
	use crate::write::{PesUnit, pes_packets};
	use std::sync::Arc;

	let mut cases = 0usize;

	// 1. Seeded Psi::new & Psi::with_break parity (valid, multi-stream holds, stills, invalid packets).
	for seed in 0u64..60 {
		let mut rng = Rng::new(seed + 1337);
		let mut packets = Vec::new();
		let pmt_pid = 0x100 + (rng.usize(4) as u16);
		let pat = Pat {
			transport_stream_id: 1,
			programs: vec![Association {
				program_number: 1,
				pmt_pid: Pid(pmt_pid),
			}],
		};
		let pat_sec = psi::encode_pat(&pat, VersionNumber::default()).unwrap();
		section_packets(&mut packets, Pid::PAT, &pat_sec, false).unwrap();

		let stream_types = [0x01u8, 0x02, 0x0f, 0x1b, 0x24, 0x33, 0x81];
		let mut streams = Vec::new();
		let count = 1 + rng.usize(4);
		for i in 0..count {
			let st = stream_types[rng.usize(stream_types.len())];
			let mut descriptors = Vec::new();
			if st == 0x1b && rng.usize(2) == 0 {
				descriptors.push(Descriptor {
					tag: 40,
					data: Bytes::from_static(&[0, 0, 0, 0x80]),
				});
			} else if st == 0x24 && rng.usize(2) == 0 {
				let mut d = vec![0u8; 13];
				d[12] = 0x40;
				descriptors.push(Descriptor {
					tag: 56,
					data: d.into(),
				});
			}
			streams.push(Es {
				stream_type: st,
				pid: Pid(0x200 + i as u16),
				descriptors,
			});
		}
		let pmt = Pmt {
			program_number: 1,
			pcr_pid: Some(Pid(0x200)),
			program_info: Vec::new(),
			streams,
		};
		let pmt_sec = psi::encode_pmt(&pmt, VersionNumber::default()).unwrap();
		section_packets(&mut packets, Pid(pmt_pid), &pmt_sec, false).unwrap();

		// Inject malformed cases on some seeds.
		if seed % 11 == 0 {
			packets.clear();
		} else if seed % 13 == 0 {
			packets.push(0x47);
		} else if seed % 17 == 0 && !packets.is_empty() {
			packets[0] = 0x00;
		} else if seed % 19 == 0 && packets.len() >= PACKET_SIZE {
			packets[3] = 0x20;
			packets[4] = 180; // invalid adaptation-only length != 183
		}

		let ref_res = ref_schedule::RefPsi::parse(&packets);
		let new_res = Psi::new(packets.clone(), Pid(0x200));
		assert_eq!(ref_res.is_ok(), new_res.is_ok(), "Psi::new ok mismatch on seed {seed}");
		if let (Ok(rp), Ok(np)) = (ref_res, new_res) {
			assert_eq!(np.holds_for_test(), rp.holds, "Psi holds mismatch on seed {seed}");
			let mut brk = packets.clone();
			if seed % 7 == 0 {
				// Extra unknown PID -> should be rejected by with_break.
				brk.extend_from_slice(&NULL_PACKET);
			} else if seed % 9 == 0 {
				brk.clear();
			}
			let ref_brk = rp.check_break(&brk);
			let new_brk = np.with_break(brk);
			assert_eq!(
				ref_brk.is_ok(),
				new_brk.is_ok(),
				"Psi::with_break ok mismatch on seed {seed}"
			);
		}
		cases += 1;
	}

	// 2. Seeded padded & unpadded Schedule runs comparing Slot::layout bytes & completions
	//    against the pre-port reference layout (including PCR wrap, rate changes, placed units,
	//    SI tables, discontinuities, and multiple PIDs).
	for seed in 0u64..100 {
		let mut rng = Rng::new(seed + 4242);
		let padded = seed % 2 == 0;
		let window = Duration::from_millis(200 + (rng.next() % 400));
		let mut schedule = Schedule::<u32>::new(window);
		let rate = if padded {
			Some((20 + rng.next() % 60) * PACKET)
		} else {
			None
		};
		schedule.set_rate(rate).unwrap();

		let vid = Pid(0x100);
		let aud = Pid(0x101);
		let cue = Pid(0x102);
		let sdt_pid = Pid(0x11);
		let pmt_pid = Pid(0x1000);
		let clock_pid = if seed % 3 == 0 { vid } else { Pid(0x1ff) };
		schedule.set_clock(clock_pid);
		schedule
			.set_buffer(
				vid,
				Buffer::new(24_000_000)
					.with_leak(20_000_000)
					.with_decoder(500_000, window),
			)
			.unwrap();
		schedule
			.set_buffer(
				aud,
				Buffer::new(2_000_000).with_decoder(8_192, Duration::from_millis(80)),
			)
			.unwrap();
		schedule
			.set_buffer(
				cue,
				Buffer::new(1_000_000).with_decoder(8_192, Duration::from_millis(100)),
			)
			.unwrap();
		if seed % 5 == 0 {
			schedule.open();
		}

		let pat_sec = psi::encode_pat(
			&Pat {
				transport_stream_id: 1,
				programs: vec![Association {
					program_number: 1,
					pmt_pid,
				}],
			},
			VersionNumber::default(),
		)
		.unwrap();
		let pmt_sec = psi::encode_pmt(
			&Pmt {
				program_number: 1,
				pcr_pid: Some(clock_pid),
				program_info: Vec::new(),
				streams: vec![
					Es {
						stream_type: 0x1b,
						pid: vid,
						descriptors: Vec::new(),
					},
					Es {
						stream_type: 0x0f,
						pid: aud,
						descriptors: Vec::new(),
					},
				],
			},
			VersionNumber::default(),
		)
		.unwrap();
		let mut psi_bytes = Vec::new();
		section_packets(&mut psi_bytes, Pid::PAT, &pat_sec, false).unwrap();
		section_packets(&mut psi_bytes, pmt_pid, &pmt_sec, false).unwrap();
		let psi = Arc::new(Psi::new(psi_bytes, clock_pid).unwrap());

		if seed % 4 == 0 {
			let mut sdt = Vec::new();
			let mut sec = vec![0u8; 40];
			sec[..3].copy_from_slice(&[0x42, 0xb0, 37]);
			section_packets(&mut sdt, sdt_pid, &sec, false).unwrap();
			schedule
				.set_si(
					(sdt_pid, 0x42),
					Si::new(sdt, Duration::from_millis(200)),
					Duration::ZERO,
				)
				.unwrap();
		}

		// Start near PCR wrap on half the seeds to verify wrap arithmetic too.
		let origin = schedule.origin();
		let base_time = if seed % 4 == 1 {
			origin + Duration::from_secs(95_443)
		} else {
			origin + Duration::from_millis(100)
		};

		let unit_count = 10 + rng.usize(20);
		let mut t = base_time;
		for u in 0..unit_count {
			if u == 0 || (u == unit_count / 2 && seed % 3 == 1) {
				let next_rate = if padded && u > 0 {
					Some((30 + rng.next() % 50) * PACKET)
				} else {
					rate
				};
				schedule.lead(Tables::new(psi.clone(), next_rate));
			}
			t += Duration::from_millis(20 + (rng.next() % 30));
			if u == unit_count / 3 && seed % 7 == 0 {
				// Force a gap/discontinuity.
				t += Duration::from_millis(1_500);
			}
			let pick = rng.usize(4);
			let (pid, unit) = if pick == 0 {
				let mut pkts = Vec::new();
				let payload = vec![(seed as u8).wrapping_add(u as u8); 120 + rng.usize(1200)];
				pes_packets(&mut pkts, &PesUnit::video(vid, 0), &payload, false).unwrap();
				let timing = Timing {
					by: t.saturating_sub(Duration::from_millis(5)),
					decode: t,
				};
				(vid, Unit::new(vid, timing, pkts).with_keyframe(u % 5 == 0))
			} else if pick == 1 {
				let mut pkts = Vec::new();
				let payload = vec![0xaa; 64 + rng.usize(300)];
				pes_packets(&mut pkts, &PesUnit::audio(aud, 0), &payload, false).unwrap();
				let timing = Timing {
					by: t.saturating_sub(Duration::from_millis(5)),
					decode: t,
				};
				(aud, Unit::new(aud, timing, pkts))
			} else {
				let mut pkts = Vec::new();
				let mut sec = vec![0x55u8; 32 + rng.usize(160)];
				let body_len = (sec.len() - 3) as u8;
				sec[..3].copy_from_slice(&[0xfc, 0xb0, body_len]);
				section_packets(&mut pkts, cue, &sec, false).unwrap();
				(
					cue,
					Unit::placed(cue, t, t + Duration::from_millis(100), pkts).with_prefix(1),
				)
			};
			let _ = pid;
			schedule.complete(u as u32);
			let _ = schedule.push(unit);

			if u % 3 == 0 {
				let known = Some(slot(t).saturating_sub(slot(window) + 2));
				while let Ok(Some(mut s)) = schedule.advance(known, false) {
					let clk = adaptation_packet(clock_pid, Some(schedule.on_wire(s.pcr)));
					let ref_out = ref_schedule::layout(&s, &clk, &NULL_PACKET);
					let new_out = s.layout(&clk, &NULL_PACKET);
					assert_eq!(new_out, ref_out, "slot layout mismatch on seed {seed} slot {}", s.index);
				}
			}
		}
		schedule.set_ended(true);
		while let Ok(Some(mut s)) = schedule.advance(None, false) {
			let clk = adaptation_packet(clock_pid, Some(schedule.on_wire(s.pcr)));
			let ref_out = ref_schedule::layout(&s, &clk, &NULL_PACKET);
			let new_out = s.layout(&clk, &NULL_PACKET);
			assert_eq!(
				new_out, ref_out,
				"final slot layout mismatch on seed {seed} slot {}",
				s.index
			);
		}
		cases += 1;
	}
	// 3. Explicit unpadded fallback cases (>30 distinct PIDs and >512 packets in a single slot).
	for &(distinct_pids, pkts_per_pid) in &[(35usize, 2usize), (4usize, 150usize)] {
		let mut schedule = Schedule::<u32>::new(Duration::from_millis(500));
		let clock_pid = Pid(0x1ff);
		schedule.set_clock(clock_pid);
		let at = schedule.origin() + Duration::from_millis(200);
		for i in 0..distinct_pids {
			let pid = Pid(0x200 + i as u16);
			let mut pkts = Vec::with_capacity(pkts_per_pid * PACKET_SIZE);
			for k in 0..pkts_per_pid {
				let mut p = [0u8; PACKET_SIZE];
				p[0] = 0x47;
				p[1] = (pid.as_u16() >> 8) as u8;
				p[2] = pid.as_u16() as u8;
				p[3] = 0x10 | ((k as u8) & 0x0f);
				p[4] = (i as u8).wrapping_add(k as u8);
				pkts.extend_from_slice(&p);
			}
			schedule.complete(i as u32);
			schedule
				.push(Unit::new(pid, Timing { by: at, decode: at }, pkts))
				.unwrap();
		}
		schedule.set_ended(true);
		while let Ok(Some(mut s)) = schedule.advance(None, false) {
			let clk = adaptation_packet(clock_pid, Some(schedule.on_wire(s.pcr)));
			let ref_out = ref_schedule::layout(&s, &clk, &NULL_PACKET);
			let new_out = s.layout(&clk, &NULL_PACKET);
			assert_eq!(
				new_out, ref_out,
				"fallback unpadded layout mismatch ({distinct_pids}x{pkts_per_pid})"
			);
		}
		cases += 1;
	}
	assert!(cases >= 162, "expected >= 162 schedule differential cases, ran {cases}");
}
