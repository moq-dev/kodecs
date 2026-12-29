//! Typed reduced-size and compound feedback. No partial result on a bad member.
use crate::{Error, api, rtp::push};
use api::Kind;
pub use api::{Fir, Nack, Report, SenderInfo, Timing};

/// TWCC receive deltas in 250 microsecond ticks, starting at Timing::base.
/// Missing packets have no delta. The 24-bit reference counts 64 ms units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportCc {
	pub timing: Timing,
	pub deltas: Vec<Option<i16>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RtcpPacket {
	SenderReport {
		sender: u32,
		info: SenderInfo,
		reports: Vec<Report>,
	},
	ReceiverReport {
		sender: u32,
		reports: Vec<Report>,
	},
	GenericNack {
		sender: u32,
		media: u32,
		lost: Vec<Nack>,
	},
	Pli {
		sender: u32,
		media: u32,
	},
	Fir {
		sender: u32,
		requests: Vec<Fir>,
	},
	TransportCc {
		sender: u32,
		media: u32,
		feedback: TransportCc,
	},
}

fn entries<T>(data: &[u8], width: usize, read: fn(&[u8]) -> Result<T, Error>) -> Result<Vec<T>, Error> {
	let mut values = Vec::new();
	values
		.try_reserve_exact(data.len() / width)
		.map_err(|_| Error::Allocation)?;
	for item in data.chunks_exact(width) {
		values.push(read(item)?);
	}
	Ok(values)
}

const MISSING: i32 = 65536;

/// Bound *aggregate* status expansion across every TWCC member. A short
/// run-length chunk can describe thousands of missing packets.
///
/// Skips well-framed members of other types (SDES, BYE, REMB, XR), so the result
/// may be empty.
pub fn parse_rtcp(mut data: &[u8], mut status_budget: usize) -> Result<Vec<RtcpPacket>, Error> {
	if data.is_empty() || data.len() > u16::MAX as usize {
		return Err(Error::Rtcp);
	}
	let mut result = Vec::new();
	while !data.is_empty() {
		let api::Control {
			sender,
			media,
			kind,
			size,
			end,
		} = api::control(data)?;
		let body = &data[..end];
		let p = match kind {
			Kind::Other => {
				data = &data[size..];
				continue;
			}
			Kind::Sr => RtcpPacket::SenderReport {
				sender,
				info: api::sender_info(&body[8..])?,
				reports: entries(&body[28..], 24, api::report)?,
			},
			Kind::Rr => RtcpPacket::ReceiverReport {
				sender,
				reports: entries(&body[8..], 24, api::report)?,
			},
			Kind::Nack => RtcpPacket::GenericNack {
				sender,
				media,
				lost: entries(&body[12..], 4, api::nack)?,
			},
			Kind::Pli => RtcpPacket::Pli { sender, media },
			Kind::Fir => RtcpPacket::Fir {
				sender,
				requests: entries(&body[12..], 8, api::fir)?,
			},
			Kind::Twcc => {
				let fci = &body[12..];
				let (timing, count) = api::timing(fci)?;
				status_budget = status_budget.checked_sub(count as usize).ok_or(Error::Limit)?;
				let mut values = Vec::new();
				values
					.try_reserve_exact(count as usize)
					.map_err(|_| Error::Allocation)?;
				values.resize(count as usize, 0);
				api::read_deltas(fci, &mut values)?;
				let mut deltas = Vec::new();
				deltas.try_reserve_exact(values.len()).map_err(|_| Error::Allocation)?;
				deltas.extend(values.into_iter().map(|v| (v != MISSING).then_some(v as i16)));
				RtcpPacket::TransportCc {
					sender,
					media,
					feedback: TransportCc { timing, deltas },
				}
			}
		};
		push(&mut result, p)?;
		data = &data[size..];
	}
	Ok(result)
}

fn write_entries<T: Copy>(
	out: &mut [u8],
	size: usize,
	items: &[T],
	write: fn(&mut [u8], T) -> Result<(), Error>,
) -> Result<(), Error> {
	if items.len() > out.len() / size {
		return Err(Error::Short);
	}
	for (dst, &item) in out.chunks_exact_mut(size).zip(items) {
		write(dst, item)?;
	}
	Ok(())
}

impl RtcpPacket {
	/// Write one packet to scratch storage. On error discard all scratch bytes.
	pub fn write(&self, out: &mut [u8]) -> Result<usize, Error> {
		if out.len() < 8 {
			return Err(Error::Short);
		}
		let (kind, sender, media, size) = match self {
			Self::SenderReport { sender, info, reports } => {
				api::write_sender(&mut out[8..], *info)?;
				write_entries(&mut out[28..], 24, reports, api::write_report)?;
				(Kind::Sr, *sender, 0, 28 + 24 * reports.len())
			}
			Self::ReceiverReport { sender, reports } => {
				write_entries(&mut out[8..], 24, reports, api::write_report)?;
				(Kind::Rr, *sender, 0, 8 + 24 * reports.len())
			}
			Self::GenericNack { sender, media, lost } => {
				write_entries(out.get_mut(12..).ok_or(Error::Short)?, 4, lost, api::write_nack)?;
				(Kind::Nack, *sender, *media, 12 + 4 * lost.len())
			}
			Self::Pli { sender, media } => (Kind::Pli, *sender, *media, 12),
			Self::Fir { sender, requests } => {
				write_entries(out.get_mut(12..).ok_or(Error::Short)?, 8, requests, api::write_fir)?;
				(Kind::Fir, *sender, 0, 12 + 8 * requests.len())
			}
			Self::TransportCc {
				sender,
				media,
				feedback,
			} => {
				if feedback.deltas.len() > u16::MAX as usize {
					return Err(Error::Limit);
				}
				let mut values = Vec::new();
				values
					.try_reserve_exact(feedback.deltas.len())
					.map_err(|_| Error::Allocation)?;
				values.extend(feedback.deltas.iter().map(|v| v.map_or(MISSING, i32::from)));
				let n = api::write_deltas(out.get_mut(12..).ok_or(Error::Short)?, feedback.timing, &values)?;
				(Kind::Twcc, *sender, *media, 12 + n)
			}
		};
		api::write_control(out, kind, sender, media, size)?;
		Ok(size)
	}
}

pub fn write_rtcp_compound(packets: &[RtcpPacket], out: &mut [u8]) -> Result<usize, Error> {
	if packets.is_empty() {
		return Err(Error::Rtcp);
	}
	let mut used = 0;
	for packet in packets {
		used += packet.write(&mut out[used..])?;
		if used > u16::MAX as usize {
			return Err(Error::Limit);
		}
	}
	Ok(used)
}
