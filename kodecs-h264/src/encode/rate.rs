//! Frame-level rate control: each frame's QP is the lowest whose predicted bits meet its budget.
#![forbid(unsafe_code)]

use std::num::NonZeroU32;

/// How an [`Encoder`](super::Encoder) spends bits, in the modes WebCodecs'
/// `VideoEncoderConfig.bitrateMode` names. Change it with [`Encoder::set_rate`](super::Encoder::set_rate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rate {
	/// Every macroblock at this QP, up to 51: lower is better quality and more bits. It bounds no
	/// bitrate or picture size, so the stream's level holds its frame size and rate but not
	/// `MaxBR` or `MinCR`. WebCodecs' `quantizer`.
	Quantizer(u8),
	/// An average of `bitrate` bits a second, each frame's overspend repaid over the next second,
	/// so frames vary within it, none taking more than a second's bits short of QP 51. Below one
	/// frame a second, that holds each frame under the average. IDRs are further limited to
	/// 100 ms of bitrate (200 ms on rendered content) or one frame, whichever is larger,
	/// unless even QP 51 cannot fit. WebCodecs' `variable`.
	Variable {
		/// Bits per second.
		bitrate: NonZeroU32,
	},
	/// [`Variable`](Self::Variable)'s average and IDR limits, and a one-second buffer that no
	/// frame overflows short of QP 51. WebCodecs' `constant`.
	Constant {
		/// Bits per second.
		bitrate: NonZeroU32,
	},
}

impl Default for Rate {
	/// QP 26, the middle of the range.
	fn default() -> Self {
		Self::Quantizer(26)
	}
}

/// `Qstep` for QP 0 to 5, doubling every six QPs (8.5.12.1).
const QSTEP: [f64; 6] = [0.625, 0.6875, 0.8125, 0.875, 1.0, 1.125];

/// How a picture's bits fall as QP rises: `sqrt(Qstep)`. Bits fall slower than `1 / Qstep`, the
/// high-rate model, since modes, vectors, and the coefficients that stay nonzero take bits at
/// every QP; on the tests' clips they fall as `Qstep` to a power between 0.35 and 0.8.
fn scale(qp: u8) -> f64 {
	(QSTEP[usize::from(qp % 6)] * f64::from(1u32 << (qp / 6))).sqrt()
}

/// An IDR picture's bits fall with `Qstep` to this power at high rate, below QP 20, while inter
/// pictures and lower-rate IDRs follow [`scale`]'s square root. The pivot keeps the models
/// continuous.
const IDR_HIGH_RATE_QP: u8 = 20;
const IDR_HIGH_RATE_EXPONENT: f64 = 0.75;

fn idr_scale(qp: u8) -> f64 {
	let base = scale(qp);
	if qp < IDR_HIGH_RATE_QP {
		let pivot = scale(IDR_HIGH_RATE_QP);
		pivot * (base / pivot).powf(2.0 * IDR_HIGH_RATE_EXPONENT)
	} else {
		base
	}
}

fn picture_scale(idr: bool, qp: u8) -> f64 {
	if idr { idr_scale(qp) } else { scale(qp) }
}

/// The most a P picture's QP falls below the last one's, as x264's `qpstep`, so an easy frame's
/// mispredicted bits don't overspend. It rises freely, so an overspend is repaid at once.
const STEP: u8 = 4;

/// How much lower an IDR picture's QP may go than the last P picture's: x264's `ipratio` of 1.4,
/// `6 * log2(1.4)`. Lower spends bits a key frame's quality no longer shows.
const KEY_OFFSET: u8 = 3;

/// How much each coded frame's weight in a [`Model`] fades per frame after it.
const DECAY: f64 = 0.5;

/// A picture type's bits, predicted as proportional to its complexity over its QP's [`scale`]:
/// the decayed sums of each coded frame's bits times its scale, and of its complexity.
#[derive(Debug, Clone, Copy)]
struct Model {
	bits: f64,
	complexity: f64,
}

impl Model {
	/// A model predicting `coefficient` bits per unit of complexity at scale 1, with the
	/// weight of one frame of complexity one, which the first coded frame outweighs.
	fn new(coefficient: f64) -> Self {
		Self {
			bits: coefficient,
			complexity: 1.0,
		}
	}

	fn predict(&self, complexity: f64, qp: u8, idr: bool) -> f64 {
		self.bits / self.complexity * complexity / picture_scale(idr, qp)
	}

	fn update(&mut self, complexity: f64, qp: u8, bits: f64, idr: bool) {
		self.bits = self.bits * DECAY + bits * picture_scale(idr, qp);
		self.complexity = self.complexity * DECAY + complexity;
	}
}

/// A bitrate's state: a leaky bucket one second long, filled by each access unit's bits and
/// drained at the bitrate, and bit models for IDR, new-content P, and inter/refinement P pictures.
pub(super) struct Control {
	/// The bits the bitrate drains each frame interval.
	frame: f64,
	/// The frames in one second, at least one.
	window: f64,
	/// One second of bits.
	buffer: f64,
	/// Whether no frame may overflow the buffer, rather than the window alone.
	constant: bool,
	/// The bucket's occupancy: the bits spent past what the bitrate has drained.
	fill: f64,
	/// IDR, new-content P, and inter/refinement P pictures' models.
	idr_model: Model,
	new_model: Model,
	inter_model: Model,
	/// Whether at least one P picture above [`Self::least`] has trained the P-picture models.
	p_trained: bool,
	/// The last P picture's QP since the most recent IDR.
	last: Option<u8>,
	/// The recent P pictures' peak complexity, fading by [`DECAY`] a picture.
	peak: f64,
	/// The least complexity a picture's bits teach the models: one unit a macroblock. Below it,
	/// as when every macroblock skips, the slice header's fixed bits outweigh the complexity's.
	least: f64,
	/// The most bits the level lets an IDR picture's and a P picture's access unit take (A.3.1's
	/// `MinCR` bounds), an IDR picture taking the first access unit's, as it is for a decoder
	/// that joins there.
	caps: [f64; 2],
}

/// Whether `part` accounts for at least half of a non-empty picture's `total` complexity.
fn is_majority(total: u64, part: u64) -> bool {
	let part = part.min(total);
	total > 0 && part >= total - part
}

/// Whether a P picture is an intra-dominated transition (such as a slide change, scene cut, or
/// new window) rather than motion/scrolling or a still-picture refinement: at least half of its
/// complexity prefers intra over a non-matching co-located reference, and intra dominates motion.
fn is_intra_transition(total: u64, intra: u64, new: u64) -> bool {
	let intra = intra.min(total);
	let moved = new.min(total).saturating_sub(intra);
	is_majority(total, intra) && intra > moved.saturating_mul(2)
}

impl Control {
	/// Control to `bitrate` bits a second at `fps`, its buffer `constant` or not, for pictures of
	/// `macroblocks` at a level that lets an IDR and a P picture's access units take `caps` bits.
	pub fn new(bitrate: NonZeroU32, constant: bool, fps: (u32, u32), macroblocks: u32, caps: [f64; 2]) -> Self {
		let bitrate = f64::from(bitrate.get());
		let fps = f64::from(fps.0) / f64::from(fps.1);
		Self {
			frame: bitrate / fps,
			window: fps.max(1.0),
			buffer: bitrate,
			constant,
			fill: 0.0,
			// Measured on kodecs-h264-reference's camera and screen sources at QP 22 to 39, where
			// IDR pictures took 0.7 to 1.1 bits per unit of complexity at scale 1, and P pictures
			// half that at the median.
			idr_model: Model::new(1.0),
			new_model: Model::new(0.5),
			inter_model: Model::new(0.5),
			p_trained: false,
			last: None,
			peak: 0.0,
			least: f64::from(macroblocks),
			caps,
		}
	}

	/// Keep the learned models and the fraction of a second owed at the new rate.
	pub fn set(&mut self, bitrate: NonZeroU32, constant: bool) {
		let buffer = f64::from(bitrate.get());
		let ratio = buffer / self.buffer;
		self.frame *= ratio;
		self.fill = (self.fill * ratio).min(buffer);
		self.buffer = buffer;
		self.constant = constant;
	}

	/// The initial QP and the bit limit for every attempt below QP 51.
	pub fn plan(
		&self,
		idr: bool,
		rendered: bool,
		complexity: u64,
		intra_complexity: u64,
		new_complexity: u64,
	) -> (u8, f64) {
		let room = self.room(idr, rendered);
		let intra_transition = !idr && is_intra_transition(complexity, intra_complexity, new_complexity);
		let model = if idr {
			self.idr_model
		} else if intra_transition {
			self.new_model
		} else {
			self.inter_model
		};
		let complexity = (complexity as f64).max(1.0);
		let lowest = |budget: f64| {
			let budget = budget.min(room);
			(0..51)
				.find(|&qp| model.predict(complexity, qp, idr) <= budget)
				.unwrap_or(51)
		};
		let space = (self.buffer - self.fill).max(0.0);
		// Repay the bucket's fill over the next second.
		let budget = self.frame - self.fill / self.window;
		let qp = match (idr, self.last) {
			// Without a preceding P picture, start a camera at the high end
			// of the measured 0.7–1.1 range to avoid a full extra encode.
			(true, None) if !rendered => lowest(room / 1.1),
			// With a rendered reference, give the key frame its quality offset on
			// both estimates. On slides-1080p the model otherwise picks QP 10 for
			// the second IDR at 8 Mbps, though QP 7 fits. Retries enforce the limit.
			(true, Some(last)) if rendered => lowest(room).max(last).saturating_sub(KEY_OFFSET),
			(true, last) => lowest(room).max(last.map_or(0, |last| last.saturating_sub(KEY_OFFSET))),
			// A scene change can draw on the remaining one-second window in proportion to its
			// new complexity: a quarter for inter motion or before any P picture has trained
			// (such as the first non-blank picture after flat startup frames, where an
			// underestimate against the 0.5 prior could otherwise fill the whole buffer), and
			// half for a rendered intra transition once P-picture coding is active.
			// Measuring from the recent peak keeps alternating easy and hard frames and
			// coarse still-picture refinements from counting as one.
			(false, Some(last)) => {
				let new = (1.0 - self.peak / complexity).max(0.0);
				let share = if rendered && intra_transition && self.p_trained {
					space / 2.0
				} else {
					space / 4.0
				};
				lowest(budget.max(new * share)).max(last.saturating_sub(STEP))
			}
			// The first P picture after an IDR has a new reference. Comparing it
			// with the previous GOP can spend a second burst as a scene change.
			(false, None) => lowest(budget),
		};
		(qp, room)
	}

	/// An IDR should serialize in the 100 ms queue of the live trace in #1004. Rendered
	/// slides need more bits up front: the near-lossless first slide of slides-1080p
	/// takes 153 kB at 8 Mbit/s (153 ms). Allow twice the time on those sources.
	/// Charge all outstanding bits against each burst, leaving one frame at low fps
	/// or after another key, subject to the one-second buffer and the level's MinCR.
	pub fn room(&self, idr: bool, rendered: bool) -> f64 {
		let space = (self.buffer - self.fill).max(0.0);
		let room = if idr {
			let burst = self.buffer * if rendered { 0.2 } else { 0.1 };
			(burst - self.fill).max(self.frame).min(space)
		} else if self.constant {
			space
		} else {
			self.buffer
		};
		room.min(self.caps[usize::from(!idr)])
	}

	/// Predict a higher QP from the attempt's own bits. Give back the key-frame
	/// quality offset on the first rendered IDR miss, then halve the distance
	/// to the maximum. Stop at three IDR retries even if the bits barely fall with QP.
	pub fn retry(idr: bool, rendered: bool, qp: u8, bits: usize, room: f64, retries: u8) -> u8 {
		if idr && retries == 2 {
			return 51;
		}
		let bits = bits as f64;
		let scale = picture_scale(idr, qp);
		let predicted = (qp + 1..51)
			.find(|&next| bits * scale / picture_scale(idr, next) <= room)
			.unwrap_or(51);
		match (idr && rendered, retries) {
			(true, 0) => predicted.max((qp + KEY_OFFSET).min(51)),
			(false, 0) => predicted,
			_ => predicted.max(qp + (51 - qp).div_ceil(2)),
		}
	}

	/// Learns from the access unit of `bits` coded at `qp` from a picture of `complexity` that
	/// the stream keeps, and adds it to the bucket. What a picture at QP 51 adds past the buffer
	/// is forgiven, since no QP repays it, so a stretch QP 51 can't hold doesn't pin the frames
	/// after it there too.
	pub fn commit(&mut self, idr: bool, complexity: u64, new_complexity: u64, qp: u8, bits: usize) {
		let (complexity_f, bits) = (complexity as f64, bits as f64);
		if complexity_f >= self.least {
			if idr {
				self.idr_model.update(complexity_f, qp, bits, true);
			} else {
				self.p_trained = true;
				self.inter_model.update(complexity_f, qp, bits, false);
				if is_majority(complexity, new_complexity) {
					self.new_model.update(complexity_f, qp, bits, false);
				}
			}
		}
		let fill = (self.fill + bits - self.frame).max(0.0);
		self.fill = if qp == 51 {
			fill.min(self.fill.max(self.buffer))
		} else {
			fill
		};
		if idr {
			self.last = None;
		} else {
			self.last = Some(qp);
			self.peak = complexity_f.max(self.peak * DECAY);
		}
	}
}
