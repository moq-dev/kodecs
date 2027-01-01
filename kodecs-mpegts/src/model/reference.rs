//! The writers, the section reader and the stream matching against slower references, written with
//! growing vectors, maps and plain slices instead of the core's packets, offsets and bit sets.

use std::collections::HashMap;
use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;

use crate::clock::{Pcr, ProgramClock, Span};
use crate::error::{ensure, malformed};
use crate::health::Continuation;
use crate::packet::{Listing, Payload, Pid, SectionReassembler, payload};
use crate::write::{self, PesUnit};
use crate::{Result, psi};

const TS_TIMESTAMP_MASK: u64 = (1 << 33) - 1;

fn timestamp(prefix: u8, ticks: u64) -> [u8; 5] {
	let ticks = ticks & TS_TIMESTAMP_MASK;
	[
		prefix << 4 | ((ticks >> 29) as u8 & 14) | 1,
		(ticks >> 22) as u8,
		(ticks >> 14) as u8 | 1,
		(ticks >> 7) as u8,
		(ticks << 1) as u8 | 1,
	]
}

fn pes_packets(out: &mut Vec<u8>, unit: &PesUnit, payload: &[u8], flag: bool) -> Result<()> {
	let id = unit.stream_id.unwrap_or(if unit.is_video { 0xe0 } else { 0xc0 });
	ensure!(psi::has_optional_header(id), "stream id {id} does not carry timestamps");
	let stamps = if unit.dts.is_some() { 10 } else { 5 };
	let len = if unit.is_video {
		0
	} else {
		u16::try_from(3 + stamps + payload.len())
			.map_err(|_| malformed!("non-video PES exceeds the 65535-byte PES_packet_length"))?
	};
	let mut prefix = [0u8; 19];
	prefix[..9].copy_from_slice(&[
		0,
		0,
		1,
		id,
		(len >> 8) as u8,
		len as u8,
		0x84,
		if unit.dts.is_some() { 0xc0 } else { 0x80 },
		stamps as u8,
	]);
	prefix[9..14].copy_from_slice(&timestamp(if unit.dts.is_some() { 3 } else { 2 }, unit.pts));
	if let Some(dts) = unit.dts {
		prefix[14..].copy_from_slice(&timestamp(1, dts));
	}
	packetize(
		out,
		unit.pid,
		&prefix[..9 + stamps],
		payload,
		(u8::from(flag) << 7) | (u8::from(unit.keyframe) << 6),
	)
}

fn packetize(out: &mut Vec<u8>, pid: Pid, mut prefix: &[u8], mut data: &[u8], mut flags: u8) -> Result<()> {
	ensure!(pid != Pid::NULL, "PID out of range: {pid}");
	let pid = pid.as_u16();
	let mut start = 0x40;
	loop {
		let take = data.len().min(184 - prefix.len() - if flags == 0 { 0 } else { 2 });
		let field = 184 - prefix.len() - take;
		out.extend_from_slice(&[
			0x47,
			start | (pid >> 8) as u8,
			pid as u8,
			if field == 0 { 0x10 } else { 0x30 },
		]);
		if field != 0 {
			out.push((field - 1) as u8);
		}
		if field > 1 {
			out.push(flags);
			out.resize(out.len() + field - 2, 0xff);
		}
		out.extend_from_slice(prefix);
		out.extend_from_slice(&data[..take]);
		data = &data[take..];
		if data.is_empty() {
			return Ok(());
		}
		prefix = &[];
		flags = 0;
		start = 0;
	}
}

fn unwrap_pts(pts: u64, at: u64) -> u128 {
	const WRAP: i128 = 1 << 33;
	let base = i128::from(at);
	let ahead = (i128::from(pts) - base).rem_euclid(WRAP);
	let ticks = base + if ahead >= WRAP / 2 { ahead - WRAP } else { ahead };
	ticks.max(0) as u128
}

fn splice_lead(section: &[u8], place: u64) -> Option<Duration> {
	/// The `pts_time` of the `splice_time()` opening `bytes`, if it specifies one, and what follows
	/// it. One that doesn't is a single byte (ANSI/SCTE 35 `splice_time()`).
	fn splice_time(bytes: &[u8]) -> Option<(Option<u64>, &[u8])> {
		let (&flags, rest) = bytes.split_first()?;
		if flags & 0x80 == 0 {
			return Some((None, rest));
		}
		let (pts, rest) = rest.split_first_chunk()?;
		Some((
			Some((u64::from(flags & 1) << 32) | u64::from(u32::from_be_bytes(*pts))),
			rest,
		))
	}

	if !crate::si::is_complete_section(section)
		|| section[0] != 0xfc
		|| *section.get(3)? != 0
		|| *section.get(4)? & 0x80 != 0
		|| !psi::crc_ok(section)
	{
		return None;
	}
	let adjustment =
		(u64::from(section[4] & 1) << 32) | u64::from(u32::from_be_bytes(section.get(5..9)?.try_into().ok()?));
	let len = (usize::from(*section.get(11)? & 0x0f) << 8) | usize::from(*section.get(12)?);
	// The CRC_32 is no part of the command, however far it declares it runs.
	let body = section.get(..section.len().checked_sub(4)?)?;
	let command = match len {
		// Older splicers leave the length unspecified, which ANSI/SCTE 35 reserves this value for.
		0xfff => body.get(14..)?,
		_ => body.get(14..14 + len)?,
	};
	let unwrap = |pts| unwrap_pts((pts + adjustment) & TS_TIMESTAMP_MASK, place);
	let ticks = match *section.get(13)? {
		0x06 => unwrap(splice_time(command)?.0?), // time_signal
		0x05 => {
			// splice_insert: event id, cancel indicator, then splice flags.
			if *command.get(4)? & 0x80 != 0 || *command.get(5)? & 0x10 != 0 {
				return None;
			}
			if command[5] & 0x40 != 0 {
				unwrap(splice_time(command.get(6..)?)?.0?)
			} else {
				let (&count, mut components) = command.get(6..)?.split_first()?;
				let mut earliest = None;
				for _ in 0..count {
					// Each is a component_tag and its splice_time.
					let (time, rest) = splice_time(components.get(1..)?)?;
					if let Some(ticks) = time.map(unwrap) {
						earliest = Some(earliest.map_or(ticks, |first: u128| first.min(ticks)));
					}
					components = rest;
				}
				earliest?
			}
		}
		_ => return None,
	};
	let lead = ticks.checked_sub(u128::from(place))?;
	Some(Duration::from_nanos(u64::try_from(lead * 1_000_000_000 / 90_000).ok()?))
}
fn adjust_splice(section: &mut [u8], offset: i128) {
	const TABLE_ID: u8 = 0xFC;
	const FIELD: i128 = 1 << 33;
	// table_id through cw_index, plus the CRC_32: the shortest section carrying the field.
	if offset == 0 || section.len() < 14 || section[0] != TABLE_ID {
		return;
	}
	// A corrupt section stays corrupt rather than gaining a CRC that vouches for it.
	if !psi::crc_ok(section) {
		return;
	}

	// pts_adjustment: the low bit of byte 4, then bytes 5..9.
	let field =
		((section[4] as u64 & 1) << 32) | u32::from_be_bytes([section[5], section[6], section[7], section[8]]) as u64;
	let adjusted = (field as i128 + offset.rem_euclid(FIELD)).rem_euclid(FIELD) as u64;
	section[4] = (section[4] & !1) | (adjusted >> 32) as u8;
	section[5..9].copy_from_slice(&(adjusted as u32).to_be_bytes());

	let body = section.len() - 4;
	let crc = psi::checksum(&section[..body]);
	section[body..].copy_from_slice(&crc.to_be_bytes());
}

fn rebase(pes: &mut [u8], offset: i128) {
	const FIELD: i128 = 1 << 33;
	if offset == 0 || psi::PesStart::parse(pes).is_err() || !psi::has_optional_header(pes[3]) {
		return;
	}
	let fields = match pes[7] >> 6 {
		0b10 => 1,
		0b11 => 2,
		_ => 0,
	};
	for field in pes[9..9 + 5 * fields].as_chunks_mut::<5>().0 {
		let value = (u64::from(field[0] >> 1) & 0x07) << 30
			| u64::from(field[1]) << 22
			| u64::from(field[2] >> 1) << 15
			| u64::from(field[3]) << 7
			| u64::from(field[4] >> 1);
		let value = (i128::from(value) + offset.rem_euclid(FIELD)).rem_euclid(FIELD) as u64;
		field[0] = (field[0] & 0xf1) | ((value >> 29) & 0x0e) as u8;
		field[1] = (value >> 22) as u8;
		field[2] = (field[2] & 0x01) | ((value >> 14) & 0xfe) as u8;
		field[3] = (value >> 7) as u8;
		field[4] = (field[4] & 0x01) | ((value << 1) & 0xfe) as u8;
	}
}

fn matching(old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) -> HashMap<Pid, Pid> {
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

/// What a packet does to the section begun.
enum Take {
	Nothing,
	Join(usize),
	Start(usize, usize),
}

fn take(pkt: &[u8; 188], continuation: Continuation, fresh: bool) -> (bool, Take) {
	let lost = match continuation {
		Continuation::Corrupt => return (true, Take::Nothing),
		Continuation::Duplicate if !fresh => return (false, Take::Nothing),
		_ => continuation == Continuation::Broken,
	};
	let bytes = match payload(pkt) {
		Payload::Malformed => return (true, Take::Nothing),
		Payload::None => return (lost, Take::Nothing),
		Payload::Bytes(bytes) => bytes,
	};
	let at = pkt.len() - bytes.len();
	if pkt[1] & 0x40 == 0 {
		return (lost, Take::Join(at));
	}
	match at + 1 + usize::from(bytes[0]) {
		start if start <= pkt.len() => (lost, Take::Start(at + 1, start)),
		_ => (true, Take::Nothing),
	}
}

/// The size of the section opening `acc`, 0 while it is partial, or `None` for stuffing and junk.
fn assembled(acc: &[u8]) -> Option<usize> {
	match acc {
		[0xff, ..] => None,
		&[_, high, low, ..] => match 3 + (usize::from(high & 15) << 8 | usize::from(low)) {
			4097.. => None,
			size => Some(if size <= acc.len() { size } else { 0 }),
		},
		_ => Some(0),
	}
}

#[derive(Default)]
struct Reassembler {
	acc: Vec<u8>,
	span: Option<Span>,
	started: bool,
}

impl Reassembler {
	fn push_at(
		&mut self,
		pkt: &[u8; 188],
		continuation: Continuation,
		source: Option<(u64, Option<&ProgramClock>)>,
		out: &mut Vec<(Option<Span>, Vec<u8>)>,
	) {
		let (lost, take) = take(pkt, continuation, !self.started);
		// The first packet since a reader began following the PID may repeat one it never got.
		self.started |= continuation != Continuation::Corrupt;
		if lost {
			self.acc.clear();
		}
		let end = source.map_or(crate::packet::PACKET_SIZE as u64, |(at, _)| {
			at.saturating_add(crate::packet::PACKET_SIZE as u64)
		});
		let clock = source.and_then(|(_, clock)| clock);
		match take {
			Take::Nothing => {}
			Take::Start(tail, start) => {
				if !self.acc.is_empty() {
					// Complete the section in progress with its tail. With nothing in
					// progress (stream just joined, or a reset dropped the partial) these
					// bytes are an orphaned fragment, so skip straight to the pointer_field.
					self.acc.extend_from_slice(&pkt[tail..start]);
					self.drain(out, clock, end - (pkt.len() - start) as u64);
				}
				// The pointer_field is a hard section boundary: drop any leftover partial
				// and start the section it points to.
				self.acc.clear();
				self.acc.extend_from_slice(&pkt[start..]);
				self.span = self.place(clock, end);
				self.drain(out, clock, end);
			}
			// A packet that starts no section and follows on none is unaligned, so it is ignored until
			// the next start, rather than resuming on stray bytes that merely look like a section.
			Take::Join(_) if self.acc.is_empty() => {}
			Take::Join(at) => {
				self.acc.extend_from_slice(&pkt[at..]);
				self.drain(out, clock, end);
			}
		}
	}

	/// Move every complete section out of `acc` into `out`, stopping at the first
	/// partial. The 3-byte header (which holds section_length) can itself be split
	/// across TS packets, so a short buffer waits for more bytes rather than being
	/// dropped. Every complete section is carried verbatim (SCTE-35 and any other
	/// private-section table on the PID); only 0xff stuffing is dropped.
	fn drain(&mut self, out: &mut Vec<(Option<Span>, Vec<u8>)>, clock: Option<&ProgramClock>, end: u64) {
		loop {
			let full = match assembled(&self.acc) {
				None => {
					self.acc.clear();
					return;
				}
				Some(0) => return,
				Some(n) => n,
			};
			out.push((self.span.take(), self.acc.drain(..full).collect()));
			self.span = self.place(clock, end);
		}
	}

	/// Where the section opening `acc`, which ends at input offset `end`, starts. All of it came in
	/// the packet `end` is in, so it starts no earlier than the input whatever offset that packet has.
	fn place(&self, clock: Option<&ProgramClock>, end: u64) -> Option<Span> {
		clock?.span(end.checked_sub(self.acc.len() as u64)?)
	}
}

/// A section `section_packets` or the SCTE-35 functions could meet: a sealed splice, sometimes cut,
/// damaged or of another kind.
fn splice() -> impl Strategy<Value = Vec<u8>> {
	let time = prop_oneof![
		Just(vec![0x7f]),
		any::<[u8; 5]>().prop_map(|mut bytes| {
			bytes[0] |= 0xfe;
			bytes.to_vec()
		}),
	];
	let components = vec((any::<u8>(), time.clone()), 0..5).prop_map(|components| {
		let mut out = vec![components.len() as u8];
		for (tag, time) in components {
			out.push(tag);
			out.extend(time);
		}
		out
	});
	let insert = (0u8..8, prop_oneof![time.clone(), components]).prop_map(|(bits, body)| {
		// The event id, whether it cancels, and then whether the program splices as one.
		let cancel = if bits == 0 { 0x80 } else { 0 };
		let program = if body[0] & 0x7e == 0x7e { 0x40 } else { 0 };
		let now = if bits == 1 { 0x10 } else { 0 };
		[vec![1, 2, 3, 4, cancel, program | now], body].concat()
	});
	let command = prop_oneof![
		(Just(6), time),
		(Just(5), insert),
		(any::<u8>(), vec(any::<u8>(), 0..20)),
	];
	let field = (any::<u8>(), any::<[u8; 4]>());
	(command, field, -2i32..3, any::<bool>(), 0..20usize).prop_map(|((kind, command), (top, low), off, open, flaw)| {
		let declared = match open {
			true => 0xfff,
			false => (command.len() as i32 + off.max(0)) as usize,
		};
		let mut out = vec![0xfc, 0x30, 0, 0, top & 1];
		out.extend(low);
		out.extend([0, 0xff, 0xf0 | (declared >> 8) as u8, declared as u8, kind]);
		out.extend(command);
		if off >= 0 {
			out.extend([0, 0]);
		}
		let length = out.len() + 4 - 3;
		out[1] |= (length >> 8) as u8;
		out[2] = length as u8;
		match flaw {
			0 => out[3] = 1,
			1 => out[4] |= 0x80,
			2 => out[0] = 0xfd,
			3 => out[2] ^= 1,
			_ => {}
		}
		out.extend(psi::checksum(&out).to_be_bytes());
		match flaw {
			4 => out.truncate(out.len() / 2),
			5 => out[6] ^= 1,
			_ => {}
		}
		out
	})
}

fn offset() -> impl Strategy<Value = i128> {
	prop_oneof![
		Just(0),
		(-20i128..20).prop_map(|by| by << 33),
		-(1i128 << 34)..1 << 34,
		any::<i128>(),
	]
}

fn same<T: PartialEq + std::fmt::Debug>(got: Result<T>, want: Result<T>) -> Result<(), TestCaseError> {
	let text = |result: Result<T>| result.map_err(|error| error.to_string());
	prop_assert_eq!(text(got), text(want));
	Ok(())
}

fn listing(kind: u8) -> Listing {
	Listing {
		stream_type: kind,
		descriptors: Vec::new(),
		sections: false,
	}
}

proptest! {
	/// Packets carry the same bytes after whatever was there, and an error leaves that alone.
	#[test]
	fn packets_are_as_the_reference_writes_them(
		before in vec(any::<u8>(), 0..3),
		pid in prop_oneof![9 => 0u16..0x1fff, 1 => Just(0x1fff)],
		len in prop_oneof![0..600usize, 65_510..65_540usize],
		(is_video, keyframe, flag) in any::<(bool, bool, bool)>(),
		(pts, dts) in any::<(u64, Option<u64>)>(),
		stream_id in any::<Option<u8>>(),
	) {
		let pid = Pid(pid);
		let payload: Vec<u8> = (0..len).map(|at| (at * 7 % 251) as u8).collect();
		let unit = PesUnit { pid, is_video, keyframe, pts, dts, stream_id };
		let run = |write: &dyn Fn(&mut Vec<u8>) -> Result<()>| {
			let mut out = before.clone();
			let result = write(&mut out);
			if result.is_err() {
				assert_eq!(out, before);
			}
			result.map(|()| out)
		};
		same(
			run(&|out| write::pes_packets(out, &unit, &payload, flag)),
			run(&|out| pes_packets(out, &unit, &payload, flag)),
		)?;
		if !payload.is_empty() {
			same(
				run(&|out| write::whole_pes_packets(out, pid, &payload, flag)),
				run(&|out| packetize(out, pid, &[], &payload, u8::from(flag) << 7)),
			)?;
		}
		let mut section = payload;
		section.truncate(4098);
		if let Some(length) = section.len().checked_sub(3) {
			section[1..3].copy_from_slice(&(length as u16).to_be_bytes());
			same(
				run(&|out| write::section_packets(out, pid, &section, flag)),
				run(&|out| packetize(out, pid, &[0], &section, u8::from(flag) << 7)),
			)?;
		}
	}

	#[test]
	fn splices_lead_and_shift_as_in_the_reference(mut section in splice(), place in any::<u64>(), offset in offset()) {
		for place in [place, place >> 31] {
			prop_assert_eq!(write::splice_lead(&section, place), splice_lead(&section, place));
		}
		let mut want = section.clone();
		adjust_splice(&mut want, offset);
		write::adjust_splice(&mut section, offset);
		prop_assert_eq!(section, want);
	}

	#[test]
	fn timestamps_shift_and_unwrap_as_in_the_reference(
		(flags, stamps) in (0u8..4, any::<[u64; 2]>()),
		stream in prop_oneof![Just(0xe0), Just(0xbe), any::<u8>()],
		flaw in 0usize..60,
		place in any::<u64>(),
		offset in offset(),
	) {
		for (pts, at) in [(stamps[0], place), (stamps[0] >> 31, place >> 31)] {
			prop_assert_eq!(write::unwrap_pts(pts, at), unwrap_pts(pts, at));
		}
		let mut pes = vec![0, 0, 1, stream, 0, 0, 0x84, flags << 6, 12];
		pes.extend(timestamp(if flags == 3 { 3 } else { 2 }, stamps[0]));
		pes.extend(timestamp(1, stamps[1]));
		pes.extend([0xff, 0xff, 1, 2, 3]);
		if let Some(byte) = pes.get_mut(flaw) {
			*byte ^= 0x11;
		}
		let mut want = pes.clone();
		rebase(&mut want, offset);
		write::rebase(&mut pes, offset);
		prop_assert_eq!(pes, want);
	}

	/// The same sections are read, each placed alike, whatever packets their stream is cut in and lost.
	#[test]
	fn sections_reassemble_as_in_the_reference(
		sections in vec(prop_oneof![0..30usize, 0..600usize, 4080..4095usize], 1..8),
		cuts in vec((1..185usize, 0u8..24, any::<u8>()), 1..120),
		clocked in any::<bool>(),
		base in prop_oneof![Just(0u64), any::<u64>()],
	) {
		let (mut stream, mut starts) = (Vec::new(), Vec::new());
		for len in sections {
			starts.push(stream.len());
			stream.extend([0x80, (len >> 8) as u8, len as u8]);
			stream.extend((0..len).map(|at| at as u8));
		}
		let mut clock = ProgramClock::default();
		clock.pcr(Pcr::new(0, 0, 0, std::time::Instant::now()));
		let clock = clocked.then_some(&clock);
		let (mut reader, mut reference) = (SectionReassembler::default(), Reassembler::default());
		let mut at = 0;
		for (index, (len, event, junk)) in cuts.into_iter().enumerate() {
			let end = stream.len().min(at + len);
			let next = starts.iter().find(|&&start| at <= start && start < end);
			let mut body = Vec::new();
			if let Some(start) = next {
				body.push(if event == 1 { junk } else { (start - at) as u8 });
			}
			body.extend(&stream[at..end]);
			if end == stream.len() || event == 2 {
				body.resize(184, 0xff);
			}
			body.truncate(184);
			let mut pkt = [0; 188];
			pkt[..4].copy_from_slice(&[0x47, if next.is_some() { 0x40 } else { 0 }, 0x21, 0x10]);
			if body.len() < 184 {
				pkt[3] = 0x30;
				pkt[4] = (183 - body.len()) as u8;
			}
			if event == 3 {
				pkt[3] = junk;
			}
			pkt[188 - body.len()..].copy_from_slice(&body);
			let continuation = match event {
				4 => Continuation::Broken,
				5 => Continuation::Corrupt,
				6 => Continuation::Duplicate,
				_ => Continuation::Contiguous,
			};
			let offset = base.wrapping_add(index as u64 * 188);
			let got = reader.read(&pkt, continuation, offset, clock).ok().unwrap();
			let mut want = Vec::new();
			reference.push_at(&pkt, continuation, Some((offset, clock)), &mut want);
			let key = |span: Option<Span>| span.map(|span| format!("{:?}", place(span)));
			prop_assert_eq!(reader.held(), reference.acc.len());
			prop_assert_eq!(key(reader.span), key(reference.span));
			prop_assert_eq!(got.len(), want.len());
			for (got, (span, data)) in got.into_iter().zip(want) {
				prop_assert_eq!(got.data, data);
				prop_assert_eq!(key(got.place.map(Span::from)), key(span));
			}
			at = if end == stream.len() { 0 } else { end };
		}
	}

	/// Few kinds and PIDs, so that streams stay, move, swap and multiply.
	#[test]
	fn streams_match_as_in_the_reference(
		old in proptest::collection::hash_map(0u16..8, 0u8..4, 0..8),
		new in proptest::collection::hash_map(0u16..8, 0u8..4, 0..8),
	) {
		let list = |listed: HashMap<u16, u8>| -> HashMap<Pid, Listing> {
			listed.into_iter().map(|(pid, kind)| (Pid(pid), listing(kind))).collect()
		};
		let (old, new) = (list(old), list(new));
		prop_assert_eq!(crate::step::matching(&old, &new), matching(&old, &new));
	}
}

/// Where a span is, which two PCRs around it tell: one just before every span, and one at the end.
fn place(span: Span) -> (u64, Option<u64>) {
	let mut clock = ProgramClock::default();
	clock.pcr(Pcr::new(0, 0, 0, std::time::Instant::now()));
	let mut last = Pcr::new(1 << 40, 0, 1, std::time::Instant::now());
	last.at = u64::MAX;
	clock.pcr(last);
	let mut span = span;
	span.place(&clock);
	(span.generation(), span.ticks())
}
