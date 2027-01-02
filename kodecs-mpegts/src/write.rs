//! TS, PES and section serialization. Continuity counters are assigned in wire order.
use crate::{
	Error, Pid, Result,
	engine::{self, PesFields, PesPacketError, WholeError, WriteError},
	error::malformed,
	psi::pes_error,
};
use std::time::Duration;
/// TR 101 290 V1.4.1 flags a gap over 100 ms; broadcast muxes emit every 25-40 ms.
pub const PCR_INTERVAL: Duration = Duration::from_millis(25);
/// A null packet: PID 0x1FFF, payload only, all stuffing. Its continuity counter
/// is don't-care (ISO 13818-1), so one template serves every one.
pub const NULL_PACKET: [u8; crate::packet::PACKET_SIZE] = {
	let mut packet = [0xff; crate::packet::PACKET_SIZE];
	packet[0] = 0x47;
	packet[1] = 0x1f;
	packet[2] = 0xff;
	packet[3] = 0x10;
	packet
};

/// Apply per-PID continuity counters after scheduling, when the wire order is known.
/// The map holds the next payload counter. An adaptation-only packet repeats its predecessor.
pub fn number<S: std::hash::BuildHasher>(
	packets: &mut [crate::packet::TsPacket],
	counters: &mut std::collections::HashMap<Pid, u8, S>,
) {
	for packet in packets {
		let pid = Pid::of(packet);
		if pid == Pid::NULL {
			continue;
		}
		let next = counters.entry(pid).or_default();
		*next = engine::number(packet, *next);
	}
}

/// Parameters for writing one PES. Timestamps are continuous 90 kHz ticks.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PesUnit {
	/// Output PID.
	pub pid: Pid,
	/// Write an unbounded video PES instead of a bounded audio PES.
	pub is_video: bool,
	/// Signal random access in the adaptation field.
	pub keyframe: bool,
	/// Presentation time in 90 kHz ticks.
	pub pts: u64,
	/// Optional decode time in 90 kHz ticks.
	pub dts: Option<u64>,
	/// Explicit stream id, or the first video or audio id.
	pub stream_id: Option<u8>,
}

impl PesUnit {
	/// A bounded audio PES on `pid` presented at `pts`, with no other field set.
	pub fn audio(pid: Pid, pts: u64) -> Self {
		Self {
			pid,
			is_video: false,
			keyframe: false,
			pts,
			dts: None,
			stream_id: None,
		}
	}

	/// The id it goes out with.
	fn stream_id(&self) -> u8 {
		self.stream_id.unwrap_or(if self.is_video { 0xe0 } else { 0xc0 })
	}

	/// An unbounded video PES on `pid` presented at `pts`, with no other field set.
	pub fn video(pid: Pid, pts: u64) -> Self {
		Self {
			is_video: true,
			..Self::audio(pid, pts)
		}
	}
}

fn write_error(error: WriteError, pid: Pid, unit: Option<&PesUnit>) -> Error {
	match error {
		WriteError::Pid => malformed!("PID out of range: {pid}"),
		WriteError::Stream => malformed!(
			"stream id {} does not carry timestamps",
			unit.map_or(0, PesUnit::stream_id)
		),
		WriteError::Length => malformed!("non-video PES exceeds the 65535-byte PES_packet_length"),
		WriteError::Empty => malformed!("empty PES"),
		WriteError::Section => malformed!("incomplete section"),
		WriteError::OutOfMemory => Error::OutOfMemory,
	}
}

/// Append a timestamped PES to the transport packet buffer. On an error, `out` is as it was.
pub fn pes_packets(out: &mut Vec<u8>, unit: &PesUnit, payload: &[u8], flag: bool) -> Result<()> {
	let fields = PesFields {
		pid: unit.pid.as_u16(),
		stream: unit.stream_id(),
		video: unit.is_video,
		keyframe: unit.keyframe,
		pts: unit.pts,
		dts: unit.dts,
	};
	engine::pes_packets(out, &fields, payload, flag).map_err(|error| write_error(error, unit.pid, Some(unit)))
}

/// Carry an already validated whole PES unchanged. On an error, `out` is as it was.
pub fn whole_pes_packets(out: &mut Vec<u8>, pid: Pid, pes: &[u8], flag: bool) -> Result<()> {
	engine::whole_pes_packets(out, pid.as_u16(), pes, flag).map_err(|error| write_error(error, pid, None))
}

/// Append one complete section, with a zero pointer field on the first packet. On an error, `out`
/// is as it was.
pub fn section_packets(out: &mut Vec<u8>, pid: Pid, section: &[u8], flag: bool) -> Result<()> {
	engine::section_packets(out, pid.as_u16(), section, flag).map_err(|error| write_error(error, pid, None))
}

/// An adaptation-only packet carrying `pcr`, if any, in 27 MHz ticks, its continuity counter
/// left for [`number`].
pub fn adaptation_packet(pid: Pid, pcr: Option<u64>) -> crate::packet::TsPacket {
	engine::adaptation_packet(pid.as_u16(), pcr)
}
/// Validated header information for a complete verbatim PES.
#[non_exhaustive]
pub struct PesPacket {
	/// Its PTS in 90 kHz ticks, as the 33-bit field carries it.
	pub pts: Option<u64>,
	/// Its DTS, likewise, where it differs from the PTS.
	pub dts: Option<u64>,
	/// Where its payload begins, past the header.
	pub payload: usize,
}

impl PesPacket {
	/// Read `bytes` as exactly one well-formed PES packet of a stream of `stream_type`:
	/// the start code, a `PES_packet_length` that matches, and a complete optional header
	/// where the `stream_id` has one (ISO 13818-1 2.4.3.6). Only video may leave the
	/// length zero, unbounded, as 2.4.3.7 permits.
	pub fn parse(bytes: &[u8], stream_type: u8) -> Result<Self> {
		let parsed = engine::parse_pes_packet(bytes, stream_type).map_err(|error| match error {
			PesPacketError::Header(error) => pes_error(error),
			PesPacketError::Whole(error, stream_id) => match error {
				WholeError::Truncated => malformed!("truncated PES header"),
				WholeError::Unbounded => malformed!(
					"PES_packet_length 0 on stream_id {stream_id:#04x}, which only a video stream may leave unbounded"
				),
				WholeError::Extension => malformed!("PES extension runs past its header"),
				WholeError::Fields(at, given) => {
					malformed!("PES optional fields need {at} bytes where PES_header_data_length gives {given}")
				}
			},
			PesPacketError::LengthMismatch(len, actual) => {
				malformed!("PES_packet_length declares {len} payload bytes where the frame holds {actual}")
			}
		})?;
		Ok(Self {
			pts: parsed.pts,
			dts: parsed.dts,
			payload: parsed.payload,
		})
	}
}

/// A 33-bit PTS read off a placed PES, on the media timeline in 90 kHz ticks: the value
/// nearest its placement `at` that the wrapped field allows, since a PES decodes close to
/// where it is placed.
pub fn unwrap_pts(pts: u64, at: u64) -> u128 {
	engine::unwrap_pts(pts, at)
}

/// Lead from transport placement (`place` in 90 kHz ticks) to the earliest explicit SCTE-35 splice time.
/// Encrypted, cancelled and immediate commands don't establish a later deadline, and neither does a
/// section failing its CRC or of a `protocol_version` other than 0.
pub fn splice_lead(section: &[u8], place: u64) -> Option<Duration> {
	engine::splice_lead(section, place).map(Duration::from_nanos)
}
/// Shift a SCTE-35 `splice_info_section`'s splice times by `offset`, the shift its media took
/// onto the output clock.
///
/// Its `pts_time` fields name the source's PTS base, which nothing downstream can recover once
/// the media moved, so the section's `pts_adjustment` (added to every `pts_time`, modulo 2^33)
/// absorbs the offset and the `CRC_32` is recomputed. The field is outside the encrypted part, so
/// an encrypted section is adjusted alike. Any other section, one too short to be a SCTE-35
/// section, or one failing its CRC is left alone.
pub fn adjust_splice(section: &mut [u8], offset: i128) {
	engine::adjust_splice(section, offset);
}

/// Move a whole PES's PTS and DTS onto the output clock in place, modulo 2^33 as a media PTS
/// moves, leaving their prefix and marker bits and every other byte as they were. The PES CRC
/// covers the previous packet's data bytes, not this header, so it stays valid.
pub fn rebase(pes: &mut [u8], offset: i128) {
	engine::rebase(pes, offset);
}

#[cfg(test)]
mod test;
