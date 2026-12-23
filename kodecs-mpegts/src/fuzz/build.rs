//! Writes the streams the seeds need that no capture has, with the crate's own writer.

use std::collections::HashMap;

use bytes::Bytes;

use crate::Pid;
use crate::descriptor::{Descriptor, opus_descriptors, opus_es_payload, registration};
use crate::packet::{PACKET_SIZE, VersionNumber};
use crate::psi::{Association, CRC, Es, Pat, Pmt, encode_pat, encode_pmt};
use crate::write::{NULL_PACKET, PesUnit, adaptation_packet, number, pes_packets, section_packets, whole_pes_packets};

pub(super) const PMT: Pid = Pid(0x1000);
pub(super) const VIDEO: Pid = Pid(0x100);
pub(super) const AUDIO: Pid = Pid(0x101);
pub(super) const CUES: Pid = Pid(0x102);

/// A long-form section around `body`, whose first five bytes are the rest of its header.
pub(super) fn section(table_id: u8, body: &[u8]) -> Vec<u8> {
	let len = body.len() + 4;
	let mut out = vec![table_id, 0xb0 | (len >> 8) as u8, len as u8];
	out.extend_from_slice(body);
	let crc = CRC.checksum(&out);
	out.extend_from_slice(&crc.to_be_bytes());
	out
}

/// A `splice_insert` at `pts`, or a `time_signal` for one.
pub(super) fn cue(pts: u64, insert: bool) -> Vec<u8> {
	let mut time = vec![0xfe | (pts >> 32) as u8];
	time.extend_from_slice(&(pts as u32).to_be_bytes());
	let (kind, command) = match insert {
		true => (5, [&[0, 0, 0, 1, 0x7f, 0xcf][..], &time, &[0, 1, 0, 0]].concat()),
		false => (6, time),
	};
	let mut body = vec![0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xf0, command.len() as u8, kind];
	body.extend_from_slice(&command);
	body.extend_from_slice(&[0, 0]);
	let mut out = section(0xfc, &body);
	// SCTE-35 sections use the short form.
	out[1] &= 0x3f;
	reseal(&mut out);
	out
}

/// Recompute a section's CRC.
pub(super) fn reseal(section: &mut [u8]) {
	let body = section.len() - 4;
	let crc = CRC.checksum(&section[..body]);
	section[body..].copy_from_slice(&crc.to_be_bytes());
}

/// An SDT actual of version `version` listing `services`.
pub(super) fn sdt(version: u8, services: &[u16]) -> Vec<u8> {
	let mut body = vec![0, 1, 0xc1 | (version << 1), 0, 0, 0, 1, 0xff];
	for service in services {
		body.extend_from_slice(&service.to_be_bytes());
		body.extend_from_slice(&[0xfc, 0x80, 5, 0x48, 3, 1, 0, 0]);
	}
	section(0x42, &body)
}

/// An EIT of `table_id` whose one event carries `len` descriptor bytes.
pub(super) fn eit(table_id: u8, version: u8, len: usize) -> Vec<u8> {
	let mut body = vec![0, 1, 0xc1 | (version << 1), 0, 0, 0, 1, 0, 1, 0, table_id];
	body.extend_from_slice(&[0, 1, 0xe0, 0, 0, 0, 0, 0, 1, 0, 0x80 | (len >> 8) as u8, len as u8]);
	body.resize(body.len() + len, version);
	section(table_id, &body)
}

/// A transport stream, its continuity counters numbered at the end.
#[derive(Default)]
pub(super) struct Mux(Vec<u8>);

impl Mux {
	pub(super) fn pat(&mut self, version: u8, programs: &[(u16, Pid)]) -> &mut Self {
		let pat = Pat {
			transport_stream_id: 1,
			programs: programs
				.iter()
				.map(|&(program_number, pmt_pid)| Association {
					program_number,
					pmt_pid,
				})
				.collect(),
		};
		self.section(
			Pid::PAT,
			&encode_pat(&pat, VersionNumber::from_u8(version).unwrap()).unwrap(),
		)
	}

	/// A PMT on `pid` for `program`, clocked by its first stream.
	pub(super) fn pmt(&mut self, pid: Pid, program: u16, version: u8, streams: Vec<Es>) -> &mut Self {
		let pmt = Pmt {
			program_number: program,
			pcr_pid: streams.first().map(|es| es.pid),
			program_info: vec![registration(b"CUEI")],
			streams,
		};
		self.section(
			pid,
			&encode_pmt(&pmt, VersionNumber::from_u8(version).unwrap()).unwrap(),
		)
	}

	pub(super) fn section(&mut self, pid: Pid, section: &[u8]) -> &mut Self {
		section_packets(&mut self.0, pid, section, false).unwrap();
		self
	}

	pub(super) fn clock(&mut self, pid: Pid, pcr: u64) -> &mut Self {
		self.0.extend(adaptation_packet(pid, Some(pcr)));
		self
	}

	pub(super) fn pes(&mut self, unit: PesUnit, payload: &[u8]) -> &mut Self {
		pes_packets(&mut self.0, &unit, payload, false).unwrap();
		self
	}

	/// `pes` cut into packets of `cuts` payload bytes each, the rest whole.
	pub(super) fn fragments(&mut self, pid: Pid, mut pes: &[u8], cuts: &[usize]) -> &mut Self {
		for (index, &cut) in cuts.iter().chain([&usize::MAX]).enumerate() {
			let (head, rest) = pes.split_at(cut.min(pes.len()));
			if head.is_empty() {
				break;
			}
			let from = self.0.len();
			whole_pes_packets(&mut self.0, pid, head, false).unwrap();
			if index > 0 {
				self.0[from + 1] &= !0x40;
			}
			pes = rest;
		}
		self
	}

	pub(super) fn nulls(&mut self, count: usize) -> &mut Self {
		self.0.extend(NULL_PACKET.repeat(count));
		self
	}

	pub(super) fn finish(&mut self) -> Vec<u8> {
		let mut out = std::mem::take(&mut self.0);
		number(out.as_chunks_mut::<PACKET_SIZE>().0, &mut HashMap::<Pid, u8>::new());
		out
	}
}

fn es(stream_type: u8, pid: Pid, descriptors: Vec<Descriptor>) -> Es {
	Es {
		stream_type,
		pid,
		descriptors,
	}
}

/// H.264, `audio`, and SCTE-35.
fn listing(audio: Es) -> Vec<Es> {
	vec![es(0x1b, VIDEO, Vec::new()), audio, es(0x86, CUES, Vec::new())]
}

/// An H.264 picture of `len` bytes, whose slice header reads no further than `first_mb`.
pub(super) fn picture(len: usize) -> Vec<u8> {
	let mut out = vec![0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 0x65, 0x88];
	out.resize(out.len() + len, 0xab);
	out
}

/// `seconds` of a broadcast: tables, SI, a clock from `start`, video with split PES headers,
/// Opus or AC-3 audio, and cues.
pub(super) fn broadcast(mux: &mut Mux, start: u64, seconds: u64, opus: bool) {
	let audio = match opus {
		true => es(6, AUDIO, opus_descriptors(2)),
		false => es(
			6,
			AUDIO,
			vec![Descriptor {
				tag: 0x6a,
				data: Bytes::from_static(&[0]),
			}],
		),
	};
	mux.pat(0, &[(1, PMT)]).pmt(PMT, 1, 0, listing(audio));
	mux.section(Pid(0x11), &sdt(0, &[1]));
	mux.section(Pid(0x12), &eit(0x4e, 0, 300));
	for frame in 0..seconds * 10 {
		let pcr = (start + frame * 2_700_000) % crate::mux_rate::PCR_WRAP;
		let pts = pcr / 300 + 9_000;
		mux.clock(VIDEO, pcr);
		let mut pes = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
		pes.extend_from_slice(&[
			0x21 | (pts >> 29) as u8 & 0x0e,
			(pts >> 22) as u8,
			1 | (pts >> 14) as u8,
			(pts >> 7) as u8,
			1 | (pts << 1) as u8,
		]);
		pes.extend(picture(200));
		mux.fragments(VIDEO, &pes, &[(frame % 14) as usize + 1, 40]);
		let payload = match opus {
			true => [opus_es_payload(&[0xfc; 60]), opus_es_payload(&[0xfc; 255])].concat(),
			false => [0x0b, 0x77, 0, 0, 0, 0x40, 0x40, 0xff].repeat(40),
		};
		let mut unit = PesUnit::audio(AUDIO, pts);
		unit.stream_id = Some(0xbd);
		mux.pes(unit, &payload);
		if frame % 5 == 0 {
			mux.section(CUES, &cue(pts + 90_000, frame % 2 == 0));
		}
		mux.nulls(1);
	}
}

/// Streams covering what the captures lack: Opus and AC-3 in private data, SI, cues, fragmented
/// PES headers, a clock wrap, a splice onto another clock, a PMT revision and several programs.
pub(super) fn streams() -> Vec<Vec<u8>> {
	let mut out = Vec::new();
	for (start, opus) in [(0, true), (crate::mux_rate::PCR_WRAP - 13_500_000, false)] {
		let mut mux = Mux::default();
		broadcast(&mut mux, start, 1, opus);
		out.push(mux.finish());
	}
	// Two encoders whose clocks were never locked: a rewind, then a leap.
	let mut mux = Mux::default();
	broadcast(&mut mux, 27_000_000_000, 1, true);
	broadcast(&mut mux, 0, 1, true);
	broadcast(&mut mux, 54_000_000_000, 1, true);
	out.push(mux.finish());
	// A revision moves the audio, and then the PAT names another program.
	let mut mux = Mux::default();
	broadcast(&mut mux, 0, 1, true);
	mux.pmt(PMT, 1, 1, vec![es(0x24, VIDEO, Vec::new()), es(0x0f, CUES, Vec::new())]);
	mux.clock(VIDEO, 30_000_000);
	mux.pes(PesUnit::audio(CUES, 100_000), &[0xff; 400]);
	mux.pat(1, &[(2, PMT)]);
	mux.pmt(PMT, 2, 0, vec![es(0x0f, AUDIO, Vec::new())]);
	mux.pes(PesUnit::audio(AUDIO, 200_000), &[0xff; 400]);
	out.push(mux.finish());
	// Three programs and a network PID, their PMTs behind one another on two PIDs.
	let mut mux = Mux::default();
	mux.pat(0, &[(0, Pid(0x10)), (1, PMT), (2, PMT), (3, Pid(0x1001))]);
	for program in 1..=3 {
		let pid = if program == 3 { Pid(0x1001) } else { PMT };
		let base = 0x100 * program;
		mux.pmt(
			pid,
			program,
			0,
			vec![es(2, Pid(base), Vec::new()), es(0x81, Pid(base + 1), Vec::new())],
		);
	}
	for frame in 0..5 {
		for program in 1..=3 {
			let video = Pid(0x100 * program);
			mux.clock(video, frame * 2_700_000);
			mux.pes(PesUnit::video(video, frame * 9_000), &[0x55; 300]);
			mux.pes(PesUnit::audio(Pid(0x100 * program + 1), frame * 9_000), &[0x77; 100]);
		}
	}
	out.push(mux.finish());
	out
}
