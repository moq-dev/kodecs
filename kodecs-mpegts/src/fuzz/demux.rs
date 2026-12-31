//! `mpegts_demux`: `flags split stream...`. Flag bit 0 reads the standalone SI PIDs, bit 1 carries
//! PES whole rather than as elementary data, and bit 2 streams video ahead of its next PES.
//! `split` cuts the stream into the chunks it arrives in.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::usage::{Cap, measure};
use super::{CAPTURES, Trace, build, chunks};
use crate::demux::{Demux, Unclaimed};
use crate::health::Continuation;
use crate::packet::{Framer, Listing, PACKET_SIZE, Payload, StreamType, TsPacket, adaptation_valid, payload, select};
use crate::pes::{Carriage, Header, Pes, STAGING_BYTES_MAX, STAGING_UNITS_MAX, Sections, Staging};
use crate::psi::{Pat, PatUpdate, Pmt};
use crate::video::{Assembly, Codec};
use crate::{Error, Pid};

const SI: u8 = 1;
const WHOLE: u8 = 2;
const STREAMED: u8 = 4;

/// The program an import follows: the first one, where the PAT lists several.
#[derive(Default)]
pub(super) struct Program {
	pub(super) number: Option<u16>,
	pub(super) identity: Option<(u16, u16)>,
	pub(super) pmt_pid: Option<Pid>,
	pub(super) pcr_pid: Option<Pid>,
	pub(super) listed: HashMap<Pid, Listing>,
}

impl Program {
	/// Follow `pat`.
	pub(super) fn pat(&mut self, pat: &Pat) {
		let entry = match select(self.number, pat) {
			Ok(Some((entry, _))) => entry,
			Err(Error::MultiplePrograms { programs }) => match select(Some(programs[0]), pat) {
				Ok(Some((entry, _))) => entry,
				_ => return,
			},
			_ => return,
		};
		self.number = Some(entry.program_number);
		self.identity = Some((pat.transport_stream_id, entry.program_number));
		self.pmt_pid = Some(entry.pmt_pid);
	}

	/// The program's PMT `packet` completed, if any.
	pub(super) fn table<'a>(&self, packet: &crate::demux::Packet<'a>) -> Option<&'a Pmt> {
		(packet.pmts.iter()).rfind(|pmt| self.pmt_pid == Some(packet.pid) && pmt.matches(self.number))
	}
}

/// One PID's PES, as an import assembles them.
#[derive(Default)]
pub(super) struct Route {
	header: Option<Header>,
	pes: Option<Pes>,
}

impl Route {
	/// Consume one packet, returning the PES it ended and the one it completed.
	pub(super) fn packet(
		&mut self,
		pkt: &TsPacket,
		continuation: Continuation,
		staging: &Arc<Staging>,
		span: Option<crate::clock::Span>,
		whole: bool,
	) -> [Option<Pes>; 2] {
		if continuation == Continuation::Duplicate {
			return [None, None];
		}
		if continuation != Continuation::Contiguous {
			*self = Self::default();
		}
		if continuation == Continuation::Corrupt || !adaptation_valid(pkt) || pkt[3] & 0xc0 != 0 {
			*self = Self::default();
			return [None, None];
		}
		let Payload::Bytes(bytes) = payload(pkt) else {
			return [None, None];
		};
		let mut ended = None;
		if pkt[1] & 0x40 != 0 {
			ended = self.pes.take();
			self.header = Some(Header::new(staging.clone(), span));
		}
		if let Some(mut header) = self.header.take() {
			let span = header.span;
			match header.push(bytes) {
				Ok(None) => {
					assert!(header.buffered() < 9 + 255, "a header held past its longest");
					self.header = Some(header);
				}
				Ok(Some(start)) => {
					let carriage = match span.filter(|_| whole) {
						Some(span) => Carriage::Whole(span),
						None => Carriage::Payload,
					};
					self.pes = Pes::start(staging.clone(), &start, start.pts, carriage).ok();
				}
				Err(_) => {}
			}
		} else if let Some(pes) = &mut self.pes
			&& pes.push(bytes).is_err()
		{
			self.pes = None;
		}
		[ended, self.pes.take_if(|pes| pes.complete())]
	}

	/// The PES still open as the input ends.
	pub(super) fn finish(self) -> Option<Pes> {
		self.pes
	}
}

/// What the import keeps for one listed PID.
enum Stream {
	Sections(Sections),
	Pes(Route),
	Video(Route, Box<Assembly>, Codec),
}

/// A media import reading the stream packet by packet.
struct Import {
	flags: u8,
	program: Program,
	staging: Arc<Staging>,
	streams: HashMap<Pid, Stream>,
	/// Streams that started a PES with a PTS, for the demux to time.
	presented: Vec<Pid>,
	unclaimed: Unclaimed,
	trace: Trace,
}

impl Import {
	/// Take the listings of a revised PMT, dropping the routes it ends.
	fn revise(&mut self, pmt: &Pmt) {
		let listed = Listing::table(pmt);
		let old = std::mem::replace(&mut self.program.listed, listed);
		self.program.pcr_pid = pmt.pcr_pid;
		self.streams
			.retain(|pid, _| old.contains_key(pid) && old.get(pid) == self.program.listed.get(pid));
		for (&pid, listing) in &self.program.listed {
			let codec = match StreamType::from_u8(listing.stream_type) {
				Some(StreamType::H264) => Some(Codec::Avc),
				Some(StreamType::H265) => Some(Codec::Hevc),
				_ => None,
			};
			self.streams.entry(pid).or_insert_with(|| match codec {
				_ if listing.sections => Stream::Sections(Sections::new(self.staging.clone())),
				Some(codec) => {
					let mut assembly = Assembly::new(codec);
					assembly.clock.temporal_poc = crate::video::temporal_poc(&listing.descriptors).unwrap_or(false);
					Stream::Video(Route::default(), Box::new(assembly), codec)
				}
				None => Stream::Pes(Route::default()),
			});
		}
		let mut pids: Vec<_> = self.program.listed.keys().copied().collect();
		pids.sort_unstable();
		self.trace.event((pids, pmt));
	}

	fn pes(trace: &mut Trace, pid: Pid, pes: Pes) {
		trace.event((pid, pes.pts, pes.dts, pes.truncated(), pes.continuation));
		trace.event((pes.split_from(), pes.span.map(|span| span.generation())));
		trace.bytes(pes.data());
	}

	/// Push `pes` and take every access unit it completes, resetting the stream on a failure.
	fn video(trace: &mut Trace, assembly: &mut Assembly, codec: Codec, pes: Option<Pes>, eof: bool) {
		if let Some(pes) = pes
			&& let Err(err) = assembly.push(pes)
		{
			trace.event(err);
			assembly.reset();
			return;
		}
		loop {
			match assembly.next(eof) {
				Ok(Some(unit)) => {
					let time = super::video::time(&mut assembly.clock, codec, &unit);
					trace.event((unit.pts, unit.reorder, unit.end_sequence, time));
					trace.bytes(&unit.data);
				}
				Ok(None) => return,
				Err(err) => {
					trace.event(err);
					assembly.reset();
					return;
				}
			}
		}
	}

	fn packet(&mut self, packet: &crate::demux::Packet) {
		let (pid, pkt, at) = (packet.pid, packet.pkt, packet.offset);
		self.trace
			.event((at, pid, packet.count, packet.continuation, &packet.pat));
		self.trace.bytes(pkt);
		for section in packet.sections {
			self.trace.bytes(section);
			self.trace.event(crate::si::identity(section));
		}
		self.trace.event(packet.pcr.map(|pcr| (pcr.at, pcr.raw)));
		self.trace.event(packet.pmts);

		if let Some(PatUpdate::Changed(pat)) = &packet.pat {
			self.program.pat(pat);
		}
		if let Some(pmt) = self.program.table(packet) {
			self.revise(pmt);
		}
		let clock = self.program.pcr_pid.and_then(|pid| packet.clock(pid));
		if self.program.pcr_pid == Some(pid)
			&& let Some(clock) = clock
		{
			self.trace
				.event((clock.elapsed(), clock.at(packet.count), clock.rate()));
			for stream in self.streams.values_mut() {
				if let Stream::Sections(sections) = stream
					&& let Some(span) = sections.span()
				{
					span.place(clock);
				}
			}
		}

		let whole = self.flags & WHOLE != 0;
		match self.streams.get_mut(&pid) {
			None => {
				let claimed = self.program.pcr_pid == Some(pid)
					|| self.program.pmt_pid == Some(pid)
					|| Unclaimed::fixed(pid, self.flags & SI != 0);
				if !claimed {
					self.unclaimed.packet(pid);
				}
			}
			Some(Stream::Sections(sections)) => match sections.push(pkt, packet.continuation, at, clock) {
				Ok(sections) => {
					for section in sections {
						assert!(crate::si::is_complete_section(section.data()));
						self.trace.event(section.span.and_then(|span| span.ticks()));
						self.trace.bytes(section.data());
					}
				}
				Err(err) => self.trace.event(err),
			},
			Some(Stream::Pes(route)) => {
				let span = clock.and_then(|clock| clock.span(at));
				for pes in route
					.packet(pkt, packet.continuation, &self.staging, span, whole)
					.into_iter()
					.flatten()
				{
					self.presented.extend(pes.pts.map(|_| pid));
					Self::pes(&mut self.trace, pid, pes);
				}
			}
			Some(Stream::Video(route, assembly, codec)) => {
				if matches!(packet.continuation, Continuation::Broken | Continuation::Corrupt) {
					assembly.reset();
				}
				for pes in route
					.packet(pkt, packet.continuation, &self.staging, None, false)
					.into_iter()
					.flatten()
				{
					self.presented.extend(pes.pts.map(|_| pid));
					Self::video(&mut self.trace, assembly, *codec, Some(pes), false);
				}
				if self.flags & STREAMED != 0
					&& let Some(pes) = &mut route.pes
				{
					let part = pes.split().expect("elementary data splits");
					Self::video(&mut self.trace, assembly, *codec, Some(part), false);
				}
			}
		}
		assert!(self.staging.bytes.load(Ordering::Relaxed) <= STAGING_BYTES_MAX);
		assert!(self.staging.units.load(Ordering::Relaxed) <= STAGING_UNITS_MAX);
	}

	/// End the input, returning everything read off it.
	fn finish(mut self, demux: &Demux) -> (u64, u64) {
		let mut streams: Vec<_> = self.streams.drain().collect();
		streams.sort_unstable_by_key(|(pid, _)| *pid);
		for (pid, stream) in streams {
			match stream {
				Stream::Sections(_) => {}
				Stream::Pes(route) => {
					if let Some(pes) = route.pes {
						Self::pes(&mut self.trace, pid, pes);
					}
				}
				Stream::Video(route, mut assembly, codec) => {
					Self::video(&mut self.trace, &mut assembly, codec, route.pes, true);
				}
			}
		}
		assert_eq!(self.staging.usage(), (0, 0), "staging outlives what it was charged for");
		self.trace.event((demux.errors(), demux.crc_errors()));
		self.trace.event(self.unclaimed.dropped());
		self.trace.finish()
	}
}

/// Read `data` in the chunks `split` cuts.
fn import(flags: u8, split: u8, data: &[u8]) -> ((u64, u64), u64) {
	let mut demux = Demux::new(flags & SI != 0);
	let mut import = Import {
		flags,
		program: Program::default(),
		staging: Arc::default(),
		streams: HashMap::new(),
		presented: Vec::new(),
		unclaimed: Unclaimed::default(),
		trace: Trace::default(),
	};
	let now = Instant::now();
	let (mut pushed, mut packets, mut end) = (0, 0, 0);
	for chunk in chunks(split, data) {
		demux.push(chunk, now.into());
		pushed += chunk.len();
		while let Some(packet) = demux.next().unwrap() {
			let at = packet.offset as usize;
			assert!(at >= end, "packets overlap");
			assert_eq!(packet.pkt[..], data[at..at + PACKET_SIZE], "a packet out of place");
			end = at + PACKET_SIZE;
			packets += 1;
			import.packet(&packet);
			for pid in import.presented.drain(..) {
				demux.pts(pid);
			}
		}
		demux.drain();
		assert!(demux.held() <= PACKET_SIZE, "a drained demux holds {}", demux.held());
		// Reading it back allocates, so only once every few chunks.
		if pushed % 64 == 0 || pushed == data.len() {
			let mut from = pushed - demux.held();
			for (bytes, _) in demux.remainder() {
				assert_eq!(
					bytes[..],
					data[from..from + bytes.len()],
					"the remainder is not the input"
				);
				from += bytes.len();
			}
			assert_eq!(from, pushed, "the remainder lost input");
		}
	}
	demux.finish();
	assert_eq!(demux.held(), 0);
	(import.finish(&demux), packets)
}

/// The packet size [`Framer::probe`] settles on and where its grid starts, probing as the chunks
/// arrive.
fn probe(split: u8, data: &[u8]) -> Option<Result<usize, String>> {
	let mut scratch = Vec::new();
	let mut pushed = 0;
	let mut chunks = chunks(split, data);
	loop {
		let chunk = chunks.next();
		scratch.extend_from_slice(chunk.unwrap_or_default());
		pushed += chunk.map_or(0, <[u8]>::len);
		match Framer::probe(&mut scratch, chunk.is_none()) {
			Ok(true) => return Some(Ok(pushed - scratch.len())),
			Ok(false) if chunk.is_none() => return None,
			Ok(false) => {}
			Err(err) => return Some(Err(err.to_string())),
		}
	}
}

const CAP: Cap = Cap {
	peak: (1 << 16, 64),
	allocated: (1 << 16, 256),
	work: (1 << 12, 64),
};

pub fn demux(input: &[u8]) -> bool {
	let [flags, split, data @ ..] = input else {
		return false;
	};
	let (whole, usage) = measure(|| (probe(0, data), import(*flags, 0, data)));
	CAP.check(data.len(), usage);
	if *split != 0 {
		let (cut, usage) = measure(|| (probe(*split, data), import(*flags, *split, data)));
		CAP.check(data.len(), usage);
		assert_eq!(whole, cut, "the output depends on the chunks");
	}
	whole.0.is_some() || whole.1.1 > 0
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let mut out = Vec::new();
	for (index, stream) in CAPTURES
		.iter()
		.copied()
		.map(<[u8]>::to_vec)
		.chain(build::streams())
		.enumerate()
	{
		out.push([&[SI | STREAMED, 90 + index as u8][..], &stream].concat());
		out.push([&[SI | WHOLE, 200][..], &stream].concat());
	}
	// Junk ahead of the grid, a torn packet inside it, and BDAV's 192-byte stride.
	let stream = &build::streams()[0];
	out.push([&[SI, 7, 0x47, 1, 2][..], &stream[..1880], &stream[1980..]].concat());
	out.push(
		[0, 0]
			.into_iter()
			.chain(
				stream[..3760]
					.chunks(PACKET_SIZE)
					.flat_map(|pkt| [pkt, &[0; 4]].concat()),
			)
			.collect(),
	);
	out
}
