//! kodecs-h265's inter prediction against FFmpeg's samples.
//!
//! This decodes the pictures of a stream with kodecs-h265's parser, picture order counts, decoded
//! picture buffer and inter prediction. kodecs-h265 doesn't reconstruct pictures with both kinds of
//! units yet, so intra ones are FFmpeg's samples, which [`h265_intra`](crate::h265_intra) checks, and
//! the residual of inter ones is transformed here (8.6). Each picture is then compared with FFmpeg's
//! whole, and later ones are predicted from it. A wrong vector, reference picture or sample shows
//! where it is, as FFmpeg predicts from its own pictures without in-loop filters too.
//!
//! The residual is written from the specification for clarity, with the names it uses.

use std::collections::BTreeMap;
use std::sync::Arc;

use kodecs_h264_harness::{Decoder as _, Picture as Theirs};
use kodecs_h265::decode::{
	CodingTreeUnit, CodingUnit, Coefficient, Frame, Inter, Mode, Motion, Partition, Picture, References, SliceData,
	TransformUnit,
};
use kodecs_h265::dpb::{self, Dpb, MAX_FRAMES, RefPicSet, Reference};
use kodecs_h265::{Parser, PocTracker, Pps, ScalingLists, SliceHeader, SliceType, Sps, Unit};

use crate::ffmpeg::Ffmpeg;
use crate::h265_intra::{access_units, sets_in_order};

/// The byte budget: larger than any NAL unit of a test stream.
const MAX_BYTES: usize = 1 << 26;

/// What a stream's comparison covered.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Compared {
	/// Pictures reconstructed.
	pub pictures: usize,
	/// Those compared with FFmpeg's.
	pub compared: usize,
	/// Those that neither decoder can start from, as they lead a random access point (8.1.3).
	pub skipped: usize,
	/// Those with intra units that FFmpeg doesn't output, and those that predict from them.
	pub unknown: usize,
	/// Inter coding units of the pictures compared.
	pub inter: usize,
	/// Prediction units that merge.
	pub merged: usize,
	/// Those that don't.
	pub explicit: usize,
	/// Coding units that are divided unevenly.
	pub asymmetric: usize,
	/// Slices that take vectors from another picture.
	pub temporal: usize,
	/// Slices with explicit weights.
	pub weighted: usize,
	/// Slices that can predict from two pictures.
	pub bi: usize,
	/// Slices with a long-term reference picture.
	pub long_term: usize,
	/// Clean random access pictures inside of a sequence, whose leading pictures predict across them.
	pub open: usize,
}

impl std::ops::AddAssign for Compared {
	fn add_assign(&mut self, other: Self) {
		self.pictures += other.pictures;
		self.compared += other.compared;
		self.skipped += other.skipped;
		self.unknown += other.unknown;
		self.inter += other.inter;
		self.merged += other.merged;
		self.explicit += other.explicit;
		self.asymmetric += other.asymmetric;
		self.temporal += other.temporal;
		self.weighted += other.weighted;
		self.bi += other.bi;
		self.long_term += other.long_term;
		self.open += other.open;
	}
}

/// A picture that FFmpeg output.
struct Owned {
	size: (usize, usize),
	/// The samples of each plane, and its stride.
	planes: [(Vec<u8>, usize); 3],
}

/// A picture in the buffer, and whether its samples are known.
struct Decoder {
	parser: Parser,
	tracker: PocTracker,
	dpb: Dpb<Arc<Frame>>,
	/// The counts of the pictures whose samples aren't known.
	unknown: Vec<i32>,
	compared: Compared,
}

/// Decodes `stream` with kodecs-h265 and with FFmpeg, comparing all samples of the pictures that FFmpeg
/// outputs.
///
/// # Errors
///
/// It describes the first difference, or what either fails on.
pub fn compare(stream: &[u8]) -> Result<Compared, String> {
	let mut ffmpeg = Ffmpeg::h265_unfiltered().map_err(|err| err.to_string())?;
	let mut frames = BTreeMap::new();
	let access_units = access_units(stream)?;
	for (id, access_unit) in access_units.iter().enumerate() {
		ffmpeg
			.send(&sets_in_order(access_unit)?, id as u64)
			.map_err(|err| format!("access unit {id}: {err}"))?;
		receive(&mut ffmpeg, &mut frames)?;
	}
	ffmpeg.flush().map_err(|err| err.to_string())?;
	receive(&mut ffmpeg, &mut frames)?;

	let mut decoder = Decoder {
		parser: Parser::new(MAX_BYTES),
		tracker: PocTracker::new(),
		dpb: Dpb::new(),
		unknown: Vec::new(),
		compared: Compared::default(),
	};
	for (id, access_unit) in access_units.iter().enumerate() {
		let theirs = frames.remove(&(id as u64));
		decoder
			.decode(access_unit, theirs.as_ref())
			.map_err(|err| format!("access unit {id}: {err}"))?;
	}
	Ok(decoder.compared)
}

fn receive(ffmpeg: &mut Ffmpeg, frames: &mut BTreeMap<u64, Owned>) -> Result<(), String> {
	while let Some(frame) = ffmpeg.receive().map_err(|err| err.to_string())? {
		let Theirs {
			id,
			width,
			height,
			planes,
		} = frame;
		let planes = planes.map(|plane| (plane.data.to_vec(), plane.stride));
		frames.insert(
			id,
			Owned {
				size: (width, height),
				planes,
			},
		);
	}
	Ok(())
}

/// A picture that is being decoded.
struct Current {
	sps: Arc<Sps>,
	pps: Arc<Pps>,
	lists: Option<ScalingLists>,
	picture: Picture,
	poc: kodecs_h265::PocOutput,
	update: kodecs_h265::PocUpdate,
	rps: RefPicSet,
	kind: u8,
	output: bool,
	frame: Frame,
	inter: Inter,
	references: Option<References>,
	/// `slice_cb_qp_offset` and `slice_cr_qp_offset`.
	qp_offsets: [i32; 2],
	unknown: bool,
	compared: Compared,
}

impl Decoder {
	fn decode(&mut self, mut access_unit: &[u8], theirs: Option<&Owned>) -> Result<(), String> {
		let mut current: Option<Current> = None;
		let mut unit = CodingTreeUnit::new().map_err(|err| err.to_string())?;
		let mut ended = None;
		loop {
			let parsed = self.parser.next(&mut access_unit).map_err(|err| err.to_string())?;
			let (nalu, header, sps, pps) = match parsed {
				None => break,
				Some(Unit::Slice { nalu, header, sps, pps }) => (nalu, header, sps, pps),
				Some(Unit::EndOfSequence { .. }) => {
					ended = Some(false);
					continue;
				}
				Some(Unit::EndOfBitstream { .. }) => {
					ended = Some(true);
					continue;
				}
				Some(_) => continue,
			};
			let kind = nalu.kind();
			if self.dpb.should_skip_rasl(kind) {
				if theirs.is_some() {
					return Err("FFmpeg output a picture that can't be decoded".into());
				}
				self.compared.skipped += usize::from(header.first_slice_segment_in_pic_flag);
				continue;
			}
			if header.first_slice_segment_in_pic_flag {
				current = Some(self.start(&nalu, &header, &sps, &pps)?);
			}
			let current = current.as_mut().ok_or("a picture without its first slice segment")?;
			if !header.dependent_slice_segment_flag {
				self.slice(current, &header)?;
			}
			let data = SliceData::new(&nalu, &header).map_err(|err| err.to_string())?;
			let mut segment = current.picture.segment(&data).map_err(|err| err.to_string())?;
			while segment.read(&mut unit).map_err(|err| err.to_string())? {
				let references = current.references.as_ref().ok_or("a slice without its header")?;
				current
					.inter
					.predict(references, &unit, &mut current.frame)
					.map_err(|err| format!("inter prediction: {err}"))?;
				let mut tree = Tree {
					unit: &unit,
					levels: unit.levels().collect(),
					x: (unit.column() * current.sps.ctb_size_y) as usize,
					y: (unit.row() * current.sps.ctb_size_y) as usize,
					lists: current.lists.as_ref(),
					qp_offsets: [
						i32::from(current.pps.cb_qp_offset) + current.qp_offsets[0],
						i32::from(current.pps.cr_qp_offset) + current.qp_offsets[1],
					],
					frame: &mut current.frame,
				};
				current.unknown |= !tree.reconstruct(theirs, &mut current.compared)?;
			}
		}
		if let Some(current) = current {
			self.finish(current, theirs)?;
		}
		match ended {
			Some(true) => self.tracker.end_of_bitstream(),
			Some(false) => self.tracker.end_of_sequence(),
			None => {}
		}
		Ok(())
	}

	fn start(
		&mut self,
		nalu: &kodecs_h265::Nalu<'_>,
		header: &SliceHeader,
		sps: &Arc<Sps>,
		pps: &Arc<Pps>,
	) -> Result<Current, String> {
		let kind = nalu.kind();
		let (poc, update) = self
			.tracker
			.derive(nalu, header, sps.log2_max_pic_order_cnt_lsb_minus4)
			.map_err(|err| err.to_string())?;
		if nalu.is_irap() {
			self.dpb.configure(MAX_FRAMES, sps).map_err(|err| err.to_string())?;
		}
		let (rps, _) = self
			.dpb
			.prepare_picture(described(kind, &poc, header), poc, header, sps)
			.map_err(|err| err.to_string())?;
		let picture = Picture::new(sps, pps).map_err(|err| err.to_string())?;
		let count = poc.pic_order_cnt as i32;
		Ok(Current {
			frame: Frame::new(&picture, count).map_err(|err| err.to_string())?,
			inter: Inter::new(&picture).map_err(|err| err.to_string())?,
			lists: pps.scaling_lists(sps),
			sps: sps.clone(),
			pps: pps.clone(),
			picture,
			poc,
			update,
			rps,
			kind,
			output: header.pic_output_flag,
			references: None,
			qp_offsets: [0; 2],
			unknown: false,
			compared: Compared {
				open: usize::from(kind == 21 && !poc.no_rasl_output_flag),
				..Default::default()
			},
		})
	}

	fn slice(&mut self, current: &mut Current, header: &SliceHeader) -> Result<(), String> {
		let lists = self
			.dpb
			.lists(&current.rps, header)
			.map_err(|err| format!("reference picture lists: {err}"))?;
		let entries = || lists.iter().flatten().flatten();
		current.unknown |= entries().any(|entry| self.unknown.contains(&entry.poc));
		let compared = &mut current.compared;
		compared.long_term += usize::from(entries().any(|entry| entry.reference == Reference::LongTerm));
		compared.bi += usize::from(header.type_ == SliceType::B);
		compared.temporal += usize::from(header.type_ != SliceType::I && header.temporal_mvp_enabled_flag);
		compared.weighted += usize::from(match header.type_ {
			SliceType::I => false,
			SliceType::P => current.pps.weighted_pred_flag,
			SliceType::B => current.pps.weighted_bipred_flag,
		});
		current.references = Some(
			References::new(&current.picture, header, current.poc.pic_order_cnt as i32, lists)
				.map_err(|err| err.to_string())?,
		);
		current.qp_offsets = [header.cb_qp_offset, header.cr_qp_offset].map(i32::from);
		Ok(())
	}

	fn finish(&mut self, mut current: Current, theirs: Option<&Owned>) -> Result<(), String> {
		if !current.picture.is_complete() {
			return Err("the picture misses coding tree units".into());
		}
		let count = current.poc.pic_order_cnt as i32;
		current.compared.pictures = 1;
		if current.unknown {
			current.compared.unknown = 1;
		} else if let Some(theirs) = theirs {
			check(&current, theirs).map_err(|err| format!("picture {count}: {err}"))?;
			current.compared.compared = 1;
			self.compared += current.compared;
		}
		if current.unknown || theirs.is_none() {
			// What it has isn't checked, so it counts for nothing else.
			self.compared += Compared {
				pictures: 1,
				unknown: current.compared.unknown,
				..Default::default()
			};
		}
		self.unknown.retain(|&other| other != count);
		if current.unknown {
			self.unknown.push(count);
		}
		current.frame.extend();
		let picture = dpb::Picture {
			pic_output_flag: current.output,
			..described_as(current.kind, &current.poc)
		};
		self.dpb
			.store_picture(picture, Arc::new(current.frame))
			.map_err(|err| err.to_string())?;
		self.tracker.commit(current.update);
		Ok(())
	}
}

fn described(kind: u8, poc: &kodecs_h265::PocOutput, header: &SliceHeader) -> dpb::Picture {
	dpb::Picture {
		pic_output_flag: header.pic_output_flag,
		..described_as(kind, poc)
	}
}

fn described_as(kind: u8, poc: &kodecs_h265::PocOutput) -> dpb::Picture {
	dpb::Picture {
		nalu_type: kind,
		no_rasl_output_flag: poc.no_rasl_output_flag,
		pic_order_cnt_val: poc.pic_order_cnt as i32,
		no_output_of_prior_pics_flag: poc.no_output_of_prior_pics_flag,
		pic_output_flag: true,
		short_term_ref_pic_set_size_bits: 0,
	}
}

/// Compares every sample of a picture.
fn check(current: &Current, theirs: &Owned) -> Result<(), String> {
	let size = (
		usize::from(current.sps.pic_width_in_luma_samples),
		usize::from(current.sps.pic_height_in_luma_samples),
	);
	if theirs.size != size {
		return Err(format!("FFmpeg's is {:?}, not {size:?}", theirs.size));
	}
	for (component, (samples, their_stride)) in theirs.planes.iter().enumerate() {
		let shift = usize::from(component > 0);
		let (width, height) = (size.0 >> shift, size.1 >> shift);
		let (start, stride) = current.frame.layout(component > 0);
		let ours = current.frame.plane(component as u8);
		for y in 0..height {
			let ours = &ours[start + y * stride..][..width];
			let theirs = &samples[y * their_stride..][..width];
			if let Some(x) = (0..width).find(|&x| ours[x] != theirs[x]) {
				return Err(format!(
					"component {component} differs at {x}, {y}: {}, but FFmpeg has {}",
					ours[x], theirs[x]
				));
			}
		}
	}
	Ok(())
}

/// A coding tree unit after its inter prediction.
struct Tree<'a> {
	unit: &'a CodingTreeUnit,
	levels: Vec<Coefficient>,
	/// Its place in the picture, in luma samples.
	x: usize,
	y: usize,
	lists: Option<&'a ScalingLists>,
	/// `pps_cb_qp_offset + slice_cb_qp_offset`, and the same for Cr.
	qp_offsets: [i32; 2],
	frame: &'a mut Frame,
}

impl Tree<'_> {
	/// Completes the samples, and says whether that is possible.
	fn reconstruct(&mut self, theirs: Option<&Owned>, compared: &mut Compared) -> Result<bool, String> {
		let units: Vec<_> = self.unit.coding_units().collect();
		let transforms: Vec<_> = self.unit.transform_units().collect();
		for motion in self.unit.prediction_units().map(|it| it.motion) {
			match motion {
				Motion::Merge(_) => compared.merged += 1,
				Motion::Explicit(..) => compared.explicit += 1,
			}
		}
		let mut is_known = true;
		for (index, unit) in units.iter().enumerate() {
			let end = units
				.get(index + 1)
				.map_or(transforms.len(), |next| usize::from(next.transform_units));
			match unit.mode {
				Mode::Intra | Mode::Pcm => match theirs {
					Some(theirs) => self.copy(unit, theirs)?,
					None => is_known = false,
				},
				Mode::Inter | Mode::Skip => {
					compared.inter += 1;
					compared.asymmetric += usize::from(matches!(
						unit.partition,
						Partition::Up | Partition::Down | Partition::Left | Partition::Right
					));
					for transform in &transforms[usize::from(unit.transform_units)..end] {
						self.transform_unit(unit, transform);
					}
				}
			}
		}
		Ok(is_known)
	}

	fn copy(&mut self, unit: &CodingUnit, theirs: &Owned) -> Result<(), String> {
		for (component, (samples, their_stride)) in theirs.planes.iter().enumerate() {
			let shift = usize::from(component > 0);
			let (x, y) = (
				(self.x + usize::from(unit.x)) >> shift,
				(self.y + usize::from(unit.y)) >> shift,
			);
			let size = 1_usize << unit.log2_size >> shift;
			let (start, stride) = self.frame.layout(component > 0);
			let ours = self.frame.plane_mut(component as u8);
			for row in y..y + size {
				let theirs = samples
					.get(row * their_stride + x..)
					.and_then(|it| it.get(..size))
					.ok_or("FFmpeg's picture is smaller")?;
				ours[start + row * stride + x..][..size].copy_from_slice(theirs);
			}
		}
		Ok(())
	}

	fn transform_unit(&mut self, unit: &CodingUnit, transform: &TransformUnit) {
		let (x, y) = (self.x + usize::from(transform.x), self.y + usize::from(transform.y));
		let mut start = usize::from(transform.levels);
		for component in 0..3 {
			let levels = start..start + usize::from(transform.counts[component]);
			start = levels.end;
			if levels.is_empty() {
				continue;
			}
			let (x, y, size, qp) = if component == 0 {
				(x, y, 1_usize << transform.log2_size, i32::from(unit.qp))
			} else {
				// The last of 4 units with 4x4 luma holds the chroma of all, from the first's position.
				let size = ((1_usize << transform.log2_size) / 2).max(4);
				let qp = chroma_qp(i32::from(unit.qp) + self.qp_offsets[component - 1]);
				((x & !7) / 2, (y & !7) / 2, size, qp)
			};
			let residual = residual(
				component,
				size,
				&self.levels[levels],
				qp,
				transform.skip[component],
				unit.bypass,
				self.lists,
			);
			let (origin, stride) = self.frame.layout(component > 0);
			let samples = self.frame.plane_mut(component as u8);
			for (row, residual) in residual.chunks(size).enumerate() {
				let samples = &mut samples[origin + (y + row) * stride + x..][..size];
				for (sample, residual) in samples.iter_mut().zip(residual) {
					*sample = (i32::from(*sample) + residual).clamp(0, 255) as u8;
				}
			}
		}
	}
}

/// The residual of an inter block's levels (8.6.2).
fn residual(
	component: usize,
	n: usize,
	levels: &[Coefficient],
	qp: i32,
	skip: bool,
	bypass: bool,
	lists: Option<&ScalingLists>,
) -> Vec<i32> {
	let mut d = vec![0; n * n];
	for level in levels {
		let (x, y) = (usize::from(level.at & 31), usize::from(level.at >> 5));
		let factor = match lists {
			Some(lists) if !(skip && n > 4) => scaling_factor(lists, component, n, x, y),
			_ => 16,
		};
		let shift = n.trailing_zeros() + 3;
		let scale = [40_i64, 45, 51, 57, 64, 72][qp as usize % 6] << (qp / 6);
		let scaled = (i64::from(level.value) * factor * scale + (1 << (shift - 1))) >> shift;
		d[y * n + x] = if bypass {
			level.value.into()
		} else {
			scaled.clamp(-32768, 32767) as i32
		};
	}
	if bypass {
		return d;
	}
	if skip {
		return d.iter().map(|&it| ((it << 7) + (1 << 11)) >> 12).collect();
	}
	let pass = |d: &[i32], shift: u32| -> Vec<i32> {
		// Each pass also swaps the axes, so that two of them leave them as they were.
		(0..n * n)
			.map(|index| {
				let (along, across) = (index % n, index / n);
				let sum: i32 = (0..n).map(|at| cosine(n, at, along) * d[at * n + across]).sum();
				((sum + (1 << (shift - 1))) >> shift).clamp(-32768, 32767)
			})
			.collect()
	};
	pass(&pass(&d, 7), 12)
}

/// `transMatrix` (8.6.4.2) of a frequency at a sample, from the cosines of a quarter turn in 32 steps as its first column rounds them.
fn cosine(n: usize, frequency: usize, at: usize) -> i32 {
	const COSINES: [i32; 33] = [
		64, 90, 90, 90, 89, 88, 87, 85, 83, 82, 80, 78, 75, 73, 70, 67, 64, 61, 57, 54, 50, 46, 43, 38, 36, 31, 25, 22,
		18, 13, 9, 4, 0,
	];
	let angle = (2 * at + 1) * frequency * (32 / n) % 128;
	let angle = angle.min(128 - angle);
	if angle > 32 {
		-COSINES[64 - angle]
	} else {
		COSINES[angle]
	}
}

/// `ScalingFactor` of an inter block (7.4.5), whose matrices come after the 3 intra ones.
fn scaling_factor(lists: &ScalingLists, component: usize, n: usize, x: usize, y: usize) -> i64 {
	let matrix = 3 + component;
	let (list, dc, ratio): (&[u8], _, _) = match n {
		4 => (&lists.scaling_list_4x4[matrix], None, 1),
		8 => (&lists.scaling_list_8x8[matrix], None, 1),
		16 => (
			&lists.scaling_list_16x16[matrix],
			Some(lists.scaling_list_dc_coef_minus8_16x16[matrix]),
			2,
		),
		_ => (
			&lists.scaling_list_32x32[matrix],
			Some(lists.scaling_list_dc_coef_minus8_32x32[matrix]),
			4,
		),
	};
	if let (0, 0, Some(dc)) = (x, y, dc) {
		return i64::from(dc) + 8;
	}
	let (x, y, n) = (x / ratio, y / ratio, n / ratio);
	// The place in the up-right diagonal scan (6.5.3): after all shorter diagonals, from the bottom left.
	let place = (0..n * n).filter(|at| (at % n + at / n, at % n) < (x + y, x)).count();
	list[place].into()
}

/// `QpC` of 4:2:0 (table 8-10), with `qPi` clipped as 8-285 does.
fn chroma_qp(index: i32) -> i32 {
	match index.clamp(0, 57) {
		index @ ..30 => index,
		index @ 30..=43 => [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37][index as usize - 30],
		index => index - 6,
	}
}
