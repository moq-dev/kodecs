//! DVB audio descriptors and the Opus-in-TS control header.
use crate::{
	Result,
	error::{Context, malformed},
};
use bytes::Bytes;

/// A descriptor with an opaque body, without the tag and length bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
	/// Descriptor tag.
	pub tag: u8,
	/// Descriptor payload.
	pub data: Bytes,
}

/// Audio format signalled on a DVB private data PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dolby {
	/// AC-3 audio.
	Ac3,
	/// Enhanced AC-3 audio.
	Eac3,
}
/// Whether any PMT registration descriptor (tag 0x05) names `format`, the 4-byte
/// `format_identifier` identifying the codec of a private-data (0x06) stream. A stream can carry
/// several, such as a mux's own beside the codec's.
pub fn registered(descriptors: &[Descriptor], format: &[u8; 4]) -> bool {
	descriptors
		.iter()
		.any(|d| d.tag == 0x05 && d.data.get(..4) == Some(&format[..]))
}

/// The Dolby audio a DVB private-data (0x06) stream's AC-3 (0x6a) or enhanced AC-3 (0x7a)
/// descriptor names (ETSI EN 300 468 Annex D), whichever comes first.
pub fn dvb_dolby(descriptors: &[Descriptor]) -> Option<Dolby> {
	descriptors.iter().find_map(|d| match d.tag {
		0x6a => Some(Dolby::Ac3),
		0x7a => Some(Dolby::Eac3),
		_ => None,
	})
}

/// The OpusHead implied by the DVB extension descriptor (tag 0x7f, ext tag 0x80).
///
/// Codes 0x00..=0x08 follow the plain Opus-in-TS table (and ffmpeg's demuxer): 0 is dual
/// mono read as one stereo stream, and 1..=8 is that many channels, family 0 up to stereo
/// and the Vorbis family 1 mapping above it. The packet shape of code 0 is one coupled
/// stream either way, so this keeps the family 0 head those streams already imported with.
///
/// 0x80 and 0x82..=0x88 are the other named layouts in Table 4-3 of the Opus-in-TS draft
/// (Xiph's "ETSI TS opus" v0.1.3, never published by ETSI): two
/// independent mono streams, and the uncoupled family 1 tables ffmpeg writes as
/// `0x80 | channels` and then does not read back. 0x81 carries the layout in the
/// descriptor (channel count, mapping family, then the stream counts and table,
/// bit-packed). A reserved code, or an explicit layout that does not parse, refuses this
/// stream. A stream with no extension descriptor stays stereo.
pub fn opus_config(descriptors: &[Descriptor]) -> Result<OpusConfig> {
	use crate::engine::LayoutError::*;
	let Some(data) = descriptors
		.iter()
		.find(|d| d.tag == 0x7f && d.data.first() == Some(&0x80))
		.map(|d| d.data.as_ref())
	else {
		return Ok(OpusConfig {
			channels: 2,
			mapping: None,
		});
	};
	let layout = crate::engine::layout(data).map_err(|error| match error {
		NoCode => malformed!("Opus extension descriptor has no channel_config_code"),
		Reserved(code) => malformed!("reserved Opus channel_config_code 0x{code:02x}"),
		TrailingCode(code) => malformed!("trailing bytes after Opus channel_config_code 0x{code:02x}"),
		Truncated => malformed!("truncated Opus channel configuration"),
		NoChannels => malformed!("Opus channel_count is zero"),
		TrailingPlain => malformed!("trailing bytes after a family 0 Opus channel configuration"),
		Plain(channels) => malformed!("channel mapping family 0 does not allow {channels} channels"),
		Streams(streams, channels) => malformed!("Opus stream_count {streams} exceeds channel_count {channels}"),
		Coupled(coupled, streams) => {
			malformed!("Opus coupled_stream_count {coupled} exceeds stream_count {streams}")
		}
		Decoded(decoded) => malformed!("Opus channel configuration has {decoded} coded channels"),
		Padding => malformed!("nonzero reserved bits in Opus channel configuration"),
		Trailing => malformed!("trailing bytes in Opus channel configuration"),
		Family => malformed!("unsupported Opus mapping family or channel count"),
		Ambisonic => malformed!("unsupported Opus ambisonic layout"),
		Mapping => malformed!("invalid Opus mapping table"),
	})?;
	Ok(OpusConfig {
		channels: u32::from(layout.channels),
		mapping: (layout.family != 0).then(|| self::Mapping {
			family: layout.family,
			streams: layout.streams,
			coupled: layout.coupled,
			table: layout
				.table
				.iter()
				.take(usize::from(layout.channels))
				.copied()
				.collect(),
		}),
	})
}

/// Channel layout signalled in a DVB Opus extension.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpusConfig {
	/// Output channel count.
	pub channels: u32,
	/// Mapping of output channels to decoded channels, absent for family zero.
	pub mapping: Option<Mapping>,
}
/// Explicit stream counts and mapping in OpusHead order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Mapping {
	/// Opus channel mapping family.
	pub family: u8,
	/// Number of coded streams.
	pub streams: u8,
	/// Number of coupled streams.
	pub coupled: u8,
	/// Output channel indices, with 255 indicating silence.
	pub table: Vec<u8>,
}
/// Validate the complete PES before exposing any of its declared Opus units.
pub fn opus_packets(mut data: &[u8]) -> Result<Vec<&[u8]>> {
	let mut packets = Vec::new();
	while !data.is_empty() {
		let (header_len, size) = parse_opus_control_header(data)?;
		let end = header_len.checked_add(size).context("Opus size overflow")?;
		let packet = data
			.get(header_len..end)
			.context("Opus access unit exceeds PES payload")?;
		packets.push(packet);
		data = data.get(end..).context("Opus access unit exceeds PES payload")?;
	}
	Ok(packets)
}

/// Parse one Opus-in-TS access-unit control header, returning `(header_len, payload_size)`.
pub(crate) fn parse_opus_control_header(data: &[u8]) -> Result<(usize, usize)> {
	use crate::engine::OpusError::*;
	crate::engine::opus_control(data).map_err(|error| {
		crate::Error::Malformed(match error {
			Truncated => "Opus control header truncated".into(),
			Sync(a, b) => format!("invalid Opus control header sync (0x{a:02x}{b:02x})"),
			Size => "Opus au_size truncated".into(),
			Overflow => "Opus size overflow".into(),
			Extension => "Opus control extension truncated".into(),
			Payload => "Opus control header exceeds payload".into(),
		})
	})
}
/// The two PMT descriptors for an Opus elementary stream: the `Opus` registration
/// descriptor (which sets the codec) and the DVB extension descriptor 0x80 carrying
/// the channel configuration. ffmpeg's demuxer requires both to recognize the stream.
///
/// `channel_config_code` is already a plain code. 1 is mono,
/// 2 is stereo, and 3..=8 is the Vorbis family 1 mapping for that many channels.
pub fn opus_descriptors(channel_config_code: u8) -> Vec<Descriptor> {
	vec![
		registration(b"Opus"),
		Descriptor {
			tag: 0x7f,
			// extension_descriptor_tag 0x80, then the plain channel_config_code.
			data: Bytes::copy_from_slice(&[0x80, channel_config_code]),
		},
	]
}

/// A registration descriptor (tag 0x05) naming the format identifier.
pub fn registration(format: &'static [u8; 4]) -> Descriptor {
	Descriptor {
		tag: 0x05,
		data: Bytes::from_static(format),
	}
}
/// Wrap a raw Opus packet in the Opus-in-TS access-unit control header, producing one
/// PES access unit. Emits the 11-bit `0x3FF` sync (no trim, no control extension), then
/// the `0xFF`-run `au_size`, then the packet.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "slice lengths fit isize and each 255-byte run is subtracted only when present"
)]
pub fn opus_es_payload(packet: &[u8]) -> Vec<u8> {
	let mut out = Vec::with_capacity(packet.len() + 4);
	// Sync 0x3FF over 11 bits: all of byte 0 (0x7F) plus the top 3 bits of byte 1. The
	// low 5 bits of byte 1 are the start-trim/end-trim/control-extension flags, all clear.
	out.push(0x7f);
	out.push(0xe0);
	// au_size: a run of 0xFF bytes summing toward the size, then a final byte < 0xFF. A
	// size that is an exact multiple of 255 still emits a terminating 0x00 byte.
	let mut n = packet.len();
	loop {
		out.push(n.min(255) as u8);
		if n < 255 {
			break;
		}
		n -= 255;
	}
	out.extend_from_slice(packet);
	out
}

#[cfg(test)]
mod test;
