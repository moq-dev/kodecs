//! POC is a timestamp only when the stream declares a proportional clock.
//!
//! kodecs-h264 owns AVC syntax and kodecs-h265 HEVC syntax. Only owned POC state
//! survives between calls.

use super::Unit;
use crate::engine::{self, Moment, Rate, TimeError, Timeline, TimingNal};
use crate::error::{Error, Result, VideoTimingKind, malformed};
use crate::pes::STAGING_BYTES_MAX;
use bytes::Bytes;

/// Keep explicit PTS in the source scale and inferred POC times in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timestamp {
	/// An explicit 90 kHz presentation time.
	Ticks(u64),
	/// A timestamp reconstructed from the proportional POC clock.
	Micros(u64),
}
impl Timestamp {
	fn moment(self) -> Moment {
		match self {
			Self::Ticks(n) => Moment::Ticks(n),
			Self::Micros(n) => Moment::Micros(n),
		}
	}
	/// Presentation time in whole microseconds, rounded down.
	#[cfg(test)]
	pub(crate) fn micros(self) -> u128 {
		match self {
			Self::Ticks(n) => u128::from(n) * 1_000_000 / 90_000,
			Self::Micros(n) => u128::from(n),
		}
	}
}

#[derive(Default)]
/// Picture order and parameter-set state for one elementary stream.
pub struct Clock {
	/// Whether the stream signals proportional POC timing.
	pub temporal_poc: bool,
	avc: kodecs_h264::PocTracker,
	hevc: Option<kodecs_h265::PocTracker>,
	timeline: Timeline,
	avc_sets: AvcSets,
	hevc_ctx: Option<kodecs_h265::Parser>,
	hevc_update: Option<Option<kodecs_h265::Parser>>,
	/// Whether staged sets went uncommitted, so a revision already offered may be needed again.
	discarded: bool,
}

// Both the timeline and the graduated HEVC parser use UnsafeCell for
// owned state. Only exclusive access to Clock can change either one.
impl std::panic::RefUnwindSafe for Clock {}

impl Default for Timeline {
	fn default() -> Self {
		Self::new()
	}
}

impl Clock {
	/// Reset picture order and anchors while retaining known parameter sets.
	pub fn reset(&mut self) {
		self.avc.reset();
		self.hevc = None;
		self.timeline.reset();
		self.discard();
	}

	/// Drop what an access unit staged but its caller never committed.
	fn discard(&mut self) {
		self.discarded |= self.avc_sets.discard();
		self.discarded |= matches!(self.hevc_update.take(), Some(Some(_)));
	}

	/// Whether to parse the splitter's retained parameter sets, at `revision`, ahead of the next
	/// access unit. Only a clock without a parser context needs them, and each revision is offered
	/// once: sets the parser refuses would otherwise be re-parsed for every picture until new ones
	/// arrive. Sets it took are offered again if their access unit was never [committed](Self::commit).
	/// Sets carried inline in an access unit are always parsed.
	pub fn bootstrap(&mut self, revision: u64) -> bool {
		self.discard();
		let discarded = std::mem::take(&mut self.discarded);
		let primed = self.avc_sets.committed.is_some() || self.hevc_ctx.is_some();
		self.timeline.bootstrap(primed, revision) || (discarded && !primed)
	}

	/// Commit staged parameter sets after the caller accepts this access unit.
	pub fn commit(&mut self) {
		self.avc_sets.commit();
		if let Some(ctx) = self.hevc_update.take() {
			self.hevc_ctx = ctx;
		}
	}

	fn stamp(
		&mut self,
		explicit: Option<Timestamp>,
		poc: i64,
		rate: Option<Rate>,
		reset: bool,
		mmco5: bool,
	) -> Result<Timestamp> {
		match self
			.timeline
			.stamp(explicit.map(Timestamp::moment), poc, rate, reset, mmco5)
		{
			Ok(Moment::Ticks(n)) => Ok(Timestamp::Ticks(n)),
			Ok(Moment::Micros(n)) => Ok(Timestamp::Micros(n)),
			Err(TimeError::MissingAnchor) => Err(Error::MissingTimestampAnchor),
			Err(TimeError::OutsideClock) => Err(malformed!("TS video timestamp outside the media clock")),
		}
	}

	/// Time one AVC access unit and stage parameter sets until [`Self::commit`]. `params` supplies
	/// retained ones when [`Self::bootstrap`] asks for them.
	pub fn avc<'a>(&mut self, unit: &Unit, params: impl Iterator<Item = &'a Bytes>) -> Result<Timestamp> {
		self.discard();
		let bootstrap: Vec<_> = match self.avc_sets.committed {
			None => params.cloned().collect(),
			Some(_) => Vec::new(),
		};
		self.avc_sets.open();
		let parsed = (|| {
			for bytes in bootstrap.into_iter().chain(nals(&unit.data).map_err(Failure::Picture)?) {
				let kind = engine::timing_nal(false, &bytes);
				let failure = match kind {
					TimingNal::Ignore => continue,
					TimingNal::Sets => Failure::Sets,
					TimingNal::Picture => Failure::Picture,
				};
				// Parameter sets are stored, and an updated SPS brings the PPSs naming it up to date.
				let kodecs_h264::Unit::Slice { nal, header, sps, .. } =
					self.avc_sets.parse(&bytes, kind).map_err(|err| match err {
						kodecs_h264::Error::Missing if matches!(kind, TimingNal::Picture) => {
							Failure::MissingSets(err.to_string())
						}
						_ => failure(err.to_string()),
					})?
				else {
					continue;
				};
				let rate = sps.vui.as_ref().and_then(|vui| vui.timing).and_then(|timing| {
					engine::avc_rate(
						self.temporal_poc,
						timing.fixed_frame_rate,
						timing.num_units_in_tick,
						timing.time_scale,
					)
				});
				let (output, update) = self
					.avc
					.derive(nal, &header, &sps)
					.map_err(|err| Failure::Picture(err.to_string()))?;
				return Ok((
					output.pic_order_cnt,
					rate,
					nal.type_ == kodecs_h264::NaluType::SliceIdr,
					output.mmco5,
					update,
				));
			}
			Err(Failure::MissingPicture)
		})();
		let (poc, rate, reset, mmco5, update) = match parsed {
			Ok(parsed) => parsed,
			Err(failure) => {
				self.avc.reset();
				self.hevc = None;
				self.timeline.reset();
				if matches!(failure, Failure::Sets(_)) {
					self.avc_sets.refused = true;
				}
				return unit.pts.ok_or_else(|| failure.into_error());
			}
		};
		let pts = self.stamp(unit.pts, poc, rate, reset, mmco5)?;
		self.avc.commit(update);
		Ok(pts)
	}

	/// Time one HEVC access unit and stage parameter sets until [`Self::commit`].
	pub fn hevc<'a>(&mut self, unit: &Unit, params: impl Iterator<Item = &'a Bytes>) -> Result<Timestamp> {
		self.discard();
		// The assembly bounds an access unit, but a PPS that waits for its SPS outlives its unit.
		let mut ctx = self
			.hevc_ctx
			.clone()
			.unwrap_or_else(|| kodecs_h265::Parser::new(STAGING_BYTES_MAX));
		let parsed = (|| {
			let bootstrap: Vec<_> = if self.hevc_ctx.is_none() {
				params.cloned().collect()
			} else {
				Vec::new()
			};
			for bytes in bootstrap.into_iter().chain(nals(&unit.data).map_err(Failure::Picture)?) {
				let failure = match engine::timing_nal(true, &bytes) {
					TimingNal::Ignore => continue,
					TimingNal::Sets => Failure::Sets,
					TimingNal::Picture => Failure::Picture,
				};
				let nal = kodecs_h265::Nalu::new(&bytes, usize::MAX).map_err(|err| failure(err.to_string()))?;
				// Parameter sets in an enhancement layer do not affect base-layer timing, and a
				// slice in one is the explicit unsupported multilayer case. Keep this decision
				// ahead of the proven parser, whose admission check rejects every non-base layer.
				if nal.layer() > 0 {
					if nal.is_slice() {
						return Err(Failure::UnsupportedMultilayer);
					}
					continue;
				}
				let parsed = match ctx.parse_unit(nal, nal.data().len()) {
					Ok(parsed) => parsed,
					Err(_err) if nal.kind() == 34 && kodecs_h265::Pps::peek_id(&nal).is_ok() => {
						// A damaged PPS whose id is still readable is irrelevant when a later
						// slice names another set. Parser eviction remains in force for that id.
						continue;
					}
					Err(err) => {
						return Err(match err {
							kodecs_h265::ParseError::MissingPps(_) | kodecs_h265::ParseError::MissingSps(_) => {
								Failure::MissingSets(err.to_string())
							}
							_ => failure(err.to_string()),
						});
					}
				};
				match parsed {
					kodecs_h265::Unit::Slice {
						nalu, header: hdr, sps, ..
					} => {
						if nalu.layer() > 0 {
							return Err(Failure::UnsupportedMultilayer);
						}
						if !hdr.first_slice_segment_in_pic_flag {
							return Err(Failure::Picture("missing first independent HEVC slice".to_owned()));
						}
						let rate = hevc_rate(&sps);
						let tracker = self.hevc.unwrap_or_default();
						let (output, update) = tracker
							.derive(&nalu, &hdr, sps.log2_max_pic_order_cnt_lsb_minus4)
							.map_err(|err| Failure::Picture(err.to_string()))?;
						return Ok((output.pic_order_cnt, rate, output.no_rasl_output_flag, tracker, update));
					}
					kodecs_h265::Unit::Vps { .. }
					| kodecs_h265::Unit::Sps { .. }
					| kodecs_h265::Unit::Pps { .. }
					| kodecs_h265::Unit::PendingPps { .. }
					| kodecs_h265::Unit::EndOfSequence { .. }
					| kodecs_h265::Unit::EndOfBitstream { .. }
					| kodecs_h265::Unit::Unsupported { .. }
					| kodecs_h265::Unit::Other { .. } => {}
				}
			}
			Err(Failure::MissingPicture)
		})();
		match parsed {
			Ok((poc, rate, reset, mut tracker, update)) => {
				self.hevc_update = Some(Some(ctx));
				let pts = self.stamp(unit.pts, poc, rate, reset, false)?;
				tracker.commit(update);
				self.hevc = Some(tracker);
				Ok(pts)
			}
			Err(failure) => {
				self.reset();
				self.hevc_update = Some(match failure {
					Failure::Picture(_) => Some(ctx),
					Failure::MissingPicture | Failure::UnsupportedMultilayer => Some(ctx),
					Failure::Sets(_) => None,
					Failure::MissingSets(_) => Some(ctx),
				});
				unit.pts.ok_or_else(|| failure.into_error())
			}
		}
	}
}

/// An AVC parser whose access units' parameter sets wait for a commit.
///
/// Cloning one copies every set stored, up to 256 PPSs, which a small access unit must not cost. So
/// two are kept, and each parses every set: one ahead of the commit and the other after it.
#[derive(Default)]
struct AvcSets {
	committed: Option<kodecs_h264::Parser>,
	/// `committed` and what is in `staged`, once needed.
	next: Option<kodecs_h264::Parser>,
	/// The open access unit's parameter sets.
	staged: Vec<Bytes>,
	/// Whether a set was refused, which could leave a stale one in use, so a commit drops them all.
	refused: bool,
}

impl AvcSets {
	/// Begin an access unit, with the last committed or discarded.
	fn open(&mut self) {
		if self.committed.is_none() {
			self.next = Some(kodecs_h264::Parser::new(STAGING_BYTES_MAX));
		}
	}

	fn parse<'a>(
		&mut self,
		nal: &'a Bytes,
		kind: TimingNal,
	) -> std::result::Result<kodecs_h264::Unit<'a>, kodecs_h264::Error> {
		if matches!(kind, TimingNal::Sets) {
			self.staged.push(nal.clone());
			if self.next.is_none() {
				self.next = self.committed.clone();
			}
		}
		// A slice changes no set, so without any staged it reads the committed ones.
		let parser = match &mut self.committed {
			Some(committed) if self.staged.is_empty() => committed,
			_ => self.next.as_mut().ok_or(kodecs_h264::Error::Missing)?,
		};
		parser.parse(nal)
	}

	fn commit(&mut self) {
		if self.refused {
			*self = Self::default();
		} else if self.committed.is_none() {
			self.committed = self.next.take();
			self.staged.clear();
		} else if !self.staged.is_empty() {
			std::mem::swap(&mut self.committed, &mut self.next);
			for nal in self.staged.drain(..) {
				// It parsed before, from the same state. Short of memory now, clone when next needed.
				if self.next.as_mut().is_some_and(|parser| parser.parse(&nal).is_err()) {
					self.next = None;
				}
			}
		}
	}

	/// Drop what no commit accepted, returning whether that leaves none of the sets it parsed.
	fn discard(&mut self) -> bool {
		let lost = self.committed.is_none() && self.next.is_some() && !self.refused;
		if self.committed.is_none() || !self.staged.is_empty() {
			self.next = None;
		}
		self.staged.clear();
		self.refused = false;
		lost
	}
}

/// Why an access unit's timing failed to parse, which decides whether the parser survives it.
#[derive(Debug)]
enum Failure {
	/// A parameter set was refused in a way that could leave the parser's sets stale.
	Sets(String),
	/// A picture named a parameter set that is absent, while the other retained sets remain valid.
	MissingSets(String),
	/// The picture was refused. Keep the parser and its stored parameter sets.
	Picture(String),
	/// No picture-bearing slice was available in the access unit.
	MissingPicture,
	/// The access unit uses a multilayer feature this timing path does not support.
	UnsupportedMultilayer,
}

impl Failure {
	fn into_error(self) -> Error {
		let (kind, detail) = match self {
			Self::Sets(detail) | Self::MissingSets(detail) => (VideoTimingKind::ParameterSet, detail),
			Self::Picture(detail) => (VideoTimingKind::SliceHeader, detail),
			Self::MissingPicture => (VideoTimingKind::MissingPicture, "no picture-bearing slice".to_owned()),
			Self::UnsupportedMultilayer => (
				VideoTimingKind::UnsupportedMultilayer,
				"multilayer HEVC timing is unsupported".to_owned(),
			),
		};
		Error::VideoTiming { kind, detail }
	}
}

/// The first slice header, the width of its POC LSB less 4, and any proportional clock of the picture whose first slice
/// segment `nal` is. A slice brings the PPS it names up to date with a changed SPS.
fn hevc_rate(sps: &kodecs_h265::Sps) -> Option<Rate> {
	let vui = sps.vui.as_ref()?;
	let timing = vui.timing.as_ref()?;
	engine::hevc_rate(
		true,
		true,
		timing.poc_proportional_to_timing_flag,
		timing.num_units_in_tick,
		timing.num_ticks_poc_diff_one_minus1,
		timing.time_scale,
	)
}

#[cfg(test)]
fn hevc_picture(
	ctx: &mut kodecs_h265::Parser,
	nal: &kodecs_h265::Nalu<'_>,
) -> std::result::Result<(kodecs_h265::SliceHeader, u8, Option<Rate>), Failure> {
	let hdr = ctx.parse_slice(nal).map_err(|err| match err {
		kodecs_h265::ParseError::MissingPps(_) | kodecs_h265::ParseError::MissingSps(_) => {
			Failure::MissingSets(err.to_string())
		}
		_ => Failure::Picture(err.to_string()),
	})?;
	if !hdr.first_slice_segment_in_pic_flag {
		return Err(Failure::Picture("missing first independent HEVC slice".to_owned()));
	}
	let pps = ctx
		.pps(hdr.pic_parameter_set_id)
		.ok_or_else(|| Failure::MissingSets("missing HEVC PPS".to_owned()))?;
	let sps = ctx
		.sps(pps.seq_parameter_set_id)
		.ok_or_else(|| Failure::MissingSets("missing HEVC SPS".to_owned()))?;
	Ok((hdr, sps.log2_max_pic_order_cnt_lsb_minus4, hevc_rate(&sps)))
}

fn nals(mut data: &[u8]) -> Result<Vec<Bytes>, String> {
	let mut nals = Vec::new();
	while let Some(nal) = kodecs_h264::split_annex_b(&mut data, STAGING_BYTES_MAX).map_err(|err| err.to_string())? {
		nals.push(Bytes::copy_from_slice(nal));
	}
	Ok(nals)
}

#[cfg(test)]
mod test;
