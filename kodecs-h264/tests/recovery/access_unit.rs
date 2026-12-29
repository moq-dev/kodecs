//! What `Decoder::decode_access_unit` says came of each picture: it comes out, or it is reported,
//! whatever the damage, and never both.

use kodecs_h264::decode::{self, Config};
use kodecs_h264::{
	Decoder, Error, Level, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile, SliceHeaderBuilder, SliceType,
	Sps, SpsBuilder, split_annex_b,
};

use super::built::{self, RECOVERY};
use super::{CLOSED, OPEN, samples, slice, starts, stream};

/// What came of an access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
	/// It holds no picture.
	Empty,
	/// Its picture came out.
	Out,
	/// Its picture was reported lost, by its own call.
	Lost(Error),
	/// Its picture was reported unfinished, by a later unit or the flush.
	Abandoned,
	/// The call failed, and its picture did not come out.
	Failed(decode::Error),
	/// The call failed after its picture was done, which came out.
	FailedAfter(decode::Error),
}

/// Decodes `units`, each tagged by its index, to what came of each and the pictures in output
/// order. Fails if any picture is unaccounted for, or accounted for twice.
fn run(units: &[Vec<u8>]) -> (Vec<Fate>, Vec<(u64, Vec<u8>)>) {
	let mut decoder = Decoder::new();
	let mut fates: Vec<Option<Fate>> = Vec::new();
	let mut pictures = Vec::new();
	let settle = |fates: &mut [Option<Fate>], tag: u64, fate| {
		let at = &mut fates[tag as usize];
		*at = Some(match (*at, fate) {
			(None, fate) => fate,
			(Some(Fate::Failed(err)), Fate::Out) => Fate::FailedAfter(err),
			(Some(before), fate) => panic!("unit {tag} is both {before:?} and {fate:?}"),
		});
	};
	let mut drain = |decoder: &mut Decoder, fates: &mut [Option<Fate>]| {
		while let Some(picture) = decoder.next_picture() {
			settle(fates, picture.tag(), Fate::Out);
			pictures.push((picture.tag(), samples(picture.planes())));
		}
	};
	for (tag, unit) in units.iter().enumerate() {
		let mut fate = None;
		let mut abandoned = None;
		match decoder.decode_access_unit(unit, tag as u64) {
			Ok(unit) => {
				abandoned = unit.abandoned;
				if !unit.picture {
					fate = Some(Fate::Empty);
				} else if let Some(err) = unit.lost {
					fate = Some(Fate::Lost(err));
				}
			}
			Err(err) => fate = Some(Fate::Failed(err)),
		}
		fates.push(fate);
		if let Some(tag) = abandoned {
			settle(&mut fates, tag, Fate::Abandoned);
		}
		drain(&mut decoder, &mut fates);
	}
	if let Some(tag) = decoder.flush() {
		settle(&mut fates, tag, Fate::Abandoned);
	}
	drain(&mut decoder, &mut fates);
	let fates = fates.into_iter().enumerate();
	let fates = fates.map(|(tag, fate)| fate.unwrap_or_else(|| panic!("nothing says what came of unit {tag}")));
	(fates.collect(), pictures)
}

fn fates(units: &[Vec<u8>]) -> Vec<Fate> {
	run(units).0
}

/// An access unit of `nals`.
fn annex_b(nals: &[&[u8]]) -> Vec<u8> {
	nals.iter().flat_map(|nal| [&[0, 0, 0, 1], *nal].concat()).collect()
}

/// `stream`'s access units: each of its pictures is one slice, after what comes with it.
fn grouped(nals: &[Vec<u8>]) -> Vec<Vec<&[u8]>> {
	let units = nals.split_inclusive(|nal| slice(nal));
	units.map(|unit| unit.iter().map(Vec::as_slice).collect()).collect()
}

/// Hand-built pictures of two macroblocks, one a slice, out at once as picture order count type 2
/// never reorders.
struct Source {
	sps: Sps,
	pps: Pps,
}

const I: SliceType = SliceType::I;
const P: SliceType = SliceType::P;

impl Source {
	fn new() -> Self {
		Self::with_profile(Profile::Main, Level::L1)
	}

	fn with_profile(profile: Profile, level: Level) -> Self {
		let sps = SpsBuilder::new(profile, level)
			.resolution(32, 16)
			.pic_order_cnt(PicOrderCnt::Decode)
			.build()
			.unwrap();
		let mut pps = PpsBuilder::new(&sps).build().unwrap();
		pps.redundant_pic_cnt_present = true;
		Self { sps, pps }
	}

	/// The SPS and PPS.
	fn sets(&self) -> [Vec<u8>; 2] {
		let (mut sps, mut pps) = (Vec::new(), Vec::new());
		self.sps.write(3, &mut sps).unwrap();
		self.pps.write(3, &mut pps).unwrap();
		[sps, pps].map(|set| split_annex_b(&mut &set[..], set.len()).unwrap().unwrap().to_vec())
	}

	/// The slice of macroblock `mb`: flat if intra, or else the reference's.
	fn slice(&self, kind: SliceType, frame_num: u32, mb: u32) -> Vec<u8> {
		self.coded(kind, frame_num, mb, 0)
	}

	/// The slice of macroblock `mb` of the picture's copy `redundant`, or the primary one for 0.
	fn coded(&self, kind: SliceType, frame_num: u32, mb: u32, redundant: u8) -> Vec<u8> {
		let idr = kind == I && frame_num == 0;
		let nal = NaluHeader {
			ref_idc: 3,
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let mut header = SliceHeaderBuilder::new(&self.sps, &self.pps, kind).frame_num(frame_num);
		if idr {
			header = header.idr_pic_id(0);
		}
		let mut header = header.build(nal).unwrap();
		header.first_mb_in_slice = mb;
		header.redundant_pic_cnt = redundant;
		built::slice(&header, nal, &self.sps, &self.pps, |bits| match kind {
			P => built::ue(bits, 1), // mb_skip_run
			_ => built::flat(bits, 0, 50 + 100 * mb as u8 + frame_num as u8),
		})
	}

	/// A whole picture's slices.
	fn picture(&self, kind: SliceType, frame_num: u32) -> Vec<u8> {
		annex_b(
			&[0, 1]
				.map(|mb| self.slice(kind, frame_num, mb))
				.each_ref()
				.map(Vec::as_slice),
		)
	}

	/// A whole IDR picture behind its parameter sets.
	fn idr(&self) -> Vec<u8> {
		let [sps, pps] = self.sets();
		[annex_b(&[&sps, &pps]), self.picture(I, 0)].concat()
	}

	/// An IDR picture, `unit` in the place of the P picture after it, that one's successor, and
	/// another IDR picture: what came of each.
	fn after_idr(&self, unit: Vec<u8>) -> [Fate; 4] {
		let units = [self.idr(), unit, self.picture(P, 2), self.idr()];
		fates(&units).try_into().unwrap()
	}
}

const REFERENCE: Fate = Fate::Lost(Error::Reference);
const INCOMPLETE: Fate = Fate::Lost(Error::Incomplete);

/// Undamaged, every access unit's picture comes out.
#[test]
fn whole_streams_come_out() {
	let source = Source::new();
	assert_eq!(source.after_idr(source.picture(P, 1)), [Fate::Out; 4]);
	for name in [OPEN, CLOSED] {
		let nals = stream(name);
		let units: Vec<_> = grouped(&nals).iter().map(|nals| annex_b(nals)).collect();
		assert_eq!(fates(&units), [Fate::Out; 40], "{name}");
	}
}

/// Every picture of a stream with B pictures is accounted for once, whichever picture is damaged
/// and however, what comes out is undamaged, and all of it does from the next key picture on.
#[test]
fn accounts_for_every_picture() {
	for name in [OPEN, CLOSED] {
		let nals = stream(name);
		let units = grouped(&nals);
		// The access units of the pictures decoding can start at.
		let starts: Vec<usize> = starts(&nals)
			.iter()
			.map(|&at| nals[..at].iter().filter(|nal| slice(nal)).count())
			.collect();
		let whole: Vec<_> = units.iter().map(|nals| annex_b(nals)).collect();
		let (_, want) = run(&whole);
		for (at, unit) in units.iter().enumerate() {
			let (coded, before) = unit.split_last().unwrap();
			let mut damages: Vec<(&str, Vec<u8>)> = [("cut to 2 bytes", 2), ("cut in half", coded.len() / 2)]
				.map(|(what, len)| (what, annex_b(&[before, &[&coded[..len]]].concat())))
				.into();
			damages.push(("without its slice", annex_b(before)));
			damages.push(("sent twice", annex_b(&[before, &[coded, coded]].concat())));
			// An escape the spec has no use for, past the last macroblock.
			damages.push(("run on", annex_b(&[before, &[&[*coded, &[0, 0, 2]].concat()]].concat())));
			for (what, damaged) in damages {
				let context = format!("{name}, unit {at} {what}");
				let mut units = whole.clone();
				// An access unit of nothing isn't one, as when a transport loses it whole.
				let gone = damaged.is_empty();
				if gone {
					units.remove(at);
				} else {
					units[at] = damaged;
				}
				let original = |tag: u64| tag + u64::from(gone && tag as usize >= at);
				let (fates, got) = run(&units);
				let got: Vec<_> = got.into_iter().map(|(tag, samples)| (original(tag), samples)).collect();
				let start = starts.iter().copied().find(|&start| start > at);
				super::check(&got, &want, start, &context);
				if !gone {
					let expected = match what {
						"without its slice" => fates[at] == Fate::Empty,
						"sent twice" => fates[at] == Fate::FailedAfter(decode::Error::Stream(Error::SecondPicture)),
						"run on" => fates[at] == Fate::Out,
						_ => matches!(fates[at], Fate::Lost(_)),
					};
					assert!(expected, "{context}: {:?}", fates[at]);
				}
				let others = fates.iter().enumerate().filter(|&(i, _)| gone || i != at);
				for (i, fate) in others {
					assert!(
						matches!(*fate, Fate::Out | REFERENCE),
						"{context}: unit {i} is {fate:?}"
					);
				}
			}
		}
	}
}

/// Joined at a recovery point, the pictures sent after it but shown before it are lost, and
/// everything else comes out.
#[test]
fn loses_the_leading_pictures_of_a_join() {
	let nals = stream(OPEN);
	let units = grouped(&nals);
	let whole: Vec<_> = units.iter().map(|nals| annex_b(nals)).collect();
	let (_, want) = run(&whole);
	let from = starts(&nals)[1];
	let join = nals[..from].iter().filter(|nal| slice(nal)).count();
	let (fates, got) = run(&whole[join..]);
	let at = want.iter().position(|&(tag, _)| tag == join as u64).unwrap();
	assert!(
		got.iter()
			.map(|(_, samples)| samples)
			.eq(want[at..].iter().map(|(_, samples)| samples))
	);
	let leading = want[..at].iter().filter(|&&(tag, _)| tag > join as u64).count();
	assert!(leading > 0);
	assert_eq!(fates.iter().filter(|&&fate| fate == REFERENCE).count(), leading);
	assert_eq!(
		fates.iter().filter(|&&fate| fate == Fate::Out).count(),
		fates.len() - leading
	);
}

/// A picture still missing slices is reported by whatever ends it: a slice of its own that skips
/// some, the next picture, or the flush.
#[test]
fn reports_missing_slices() {
	let source = Source::new();
	let [first, last] = [0, 1].map(|mb| source.slice(P, 1, mb));
	assert_eq!(
		source.after_idr(annex_b(&[&first])),
		[Fate::Out, Fate::Abandoned, REFERENCE, Fate::Out]
	);
	assert_eq!(
		source.after_idr(annex_b(&[&last])),
		[Fate::Out, INCOMPLETE, REFERENCE, Fate::Out]
	);
	// The slice again, rather than the next.
	assert_eq!(
		source.after_idr(annex_b(&[&first, &first, &last])),
		[Fate::Out, INCOMPLETE, REFERENCE, Fate::Out]
	);
	assert_eq!(fates(&[source.idr(), annex_b(&[&first])]), [Fate::Out, Fate::Abandoned]);
	// The parameter sets of the next picture don't end it, but its first slice does.
	let [sps, pps] = source.sets();
	let units = [source.idr(), annex_b(&[&first]), annex_b(&[&sps, &pps]), source.idr()];
	assert_eq!(fates(&units), [Fate::Out, Fate::Abandoned, Fate::Empty, Fate::Out]);
}

/// A picture whose slices come over two calls decodes under the first's tag. When the second's
/// don't complete it, both are lost.
#[test]
fn a_picture_may_span_calls() {
	let source = Source::new();
	let [first, last] = [0, 1].map(|mb| annex_b(&[&source.slice(P, 1, mb)]));
	let mut decoder = Decoder::new();
	let mut send = |unit: &[u8], tag| {
		let unit = decoder.decode_access_unit(unit, tag).unwrap();
		let out: Vec<_> = std::iter::from_fn(|| decoder.next_picture().map(|p| p.tag())).collect();
		(unit.lost, unit.abandoned, out)
	};
	assert_eq!(send(&source.idr(), 10), (None, None, vec![10]));
	assert_eq!(send(&first, 11), (None, None, vec![]));
	assert_eq!(send(&last, 12), (None, None, vec![11]));

	assert_eq!(send(&annex_b(&[&source.slice(P, 2, 0)]), 13), (None, None, vec![]));
	// Its last slice cut off within the macroblock.
	let cut = source.slice(I, 2, 1);
	assert_eq!(
		send(&annex_b(&[&cut[..cut.len() / 2]]), 14),
		(Some(Error::Eof), Some(13), vec![])
	);
	assert_eq!(send(&source.idr(), 15), (None, None, vec![15]));
}

/// An access unit decodes at most one picture. Once that is done a second is an error, so a small
/// unit can't hold a decoder for long, and before, both are lost.
#[test]
fn decodes_one_picture() {
	let source = Source::new();
	let second = decode::Error::Stream(Error::SecondPicture);
	let two = [source.picture(P, 1), source.picture(P, 2)].concat();
	assert_eq!(
		source.after_idr(two),
		[Fate::Out, Fate::FailedAfter(second), REFERENCE, Fate::Out]
	);
	let cut = [annex_b(&[&source.slice(P, 1, 0)]), source.picture(P, 2)].concat();
	assert_eq!(source.after_idr(cut), [Fate::Out, INCOMPLETE, REFERENCE, Fate::Out]);
	// The whole stream as one unit.
	let all = [source.idr(), source.picture(P, 1), source.idr()].concat();
	assert_eq!(fates(&[all]), [Fate::FailedAfter(second)]);
}

/// A redundant slice stands in for nothing: it costs nothing when damaged, and is no picture alone.
#[test]
fn skips_redundant_slices() {
	let source = Source::new();
	let [first, last] = [0, 1].map(|mb| source.slice(P, 1, mb));
	let [spare, other] = [0, 1].map(|mb| source.coded(P, 1, mb, 1));
	let damaged = [&spare[..], &[0, 0, 2]].concat();
	assert_eq!(
		source.after_idr(annex_b(&[&first, &last, &spare, &other])),
		[Fate::Out; 4]
	);
	assert_eq!(
		source.after_idr(annex_b(&[&damaged, &first, &damaged, &last])),
		[Fate::Out; 4]
	);
	assert_eq!(
		source.after_idr(annex_b(&[&spare, &other])),
		[Fate::Out, INCOMPLETE, REFERENCE, Fate::Out]
	);
}

/// A damaged parameter set fails the access unit it opens, whose slices may have been coded
/// against what it replaced, but no unit after its replacement.
#[test]
fn a_damaged_parameter_set_fails_its_unit() {
	let source = Source::new();
	let [sps, pps] = source.sets();
	let slices = [0, 1].map(|mb| source.slice(I, 0, mb));
	let unit = |sps: &[u8], pps: &[u8]| annex_b(&[sps, pps, &slices[0], &slices[1]]);
	let failed = |unit| {
		let units = [source.idr(), unit, source.picture(P, 1), source.idr()];
		let fates = fates(&units);
		assert!(matches!(fates[2], Fate::Lost(_)), "{fates:?}");
		assert_eq!((fates[0], fates[3]), (Fate::Out, Fate::Out));
		match fates[1] {
			Fate::Failed(decode::Error::Stream(err)) => err,
			fate => panic!("{fate:?}"),
		}
	};
	failed(unit(&sps[..5], &pps));
	failed(unit(&sps, &pps[..1]));
	// forbidden_zero_bit makes a unit of any type unreadable, so it may have been one.
	let unreadable = |nal: &[u8]| [&[nal[0] | 0x80], &nal[1..]].concat();
	assert_eq!(failed(unit(&unreadable(&sps), &pps)), Error::Range);
	assert_eq!(failed(unit(&sps, &unreadable(&pps))), Error::Range);

	// After the picture, one costs only what names it.
	let trailing = [source.picture(P, 1), annex_b(&[&sps[..5]])].concat();
	let fates = source.after_idr(trailing);
	assert_eq!(fates, [Fate::Out, Fate::Out, Fate::Lost(Error::Missing), Fate::Out]);
}

/// Other units cost the picture nothing when damaged, nor do the SVC and MVC extensions', which
/// the base layer decodes without.
#[test]
fn other_units_cost_nothing() {
	let source = Source::new();
	let [first, last] = [0, 1].map(|mb| source.slice(P, 1, mb));
	let units: [&[u8]; 8] = [
		&[9, 0x10],                         // an access unit delimiter
		&[6, 5, 0, 0, 2, 0x80],             // SEI with a bad escape
		&[12, 0xff, 0, 0, 2],               // filler
		&[0x6e, 0xc0, 0x80, 0x07, 0x80],    // a prefix unit
		&[0x6f, 0xc0, 0, 0, 2],             // a subset SPS
		&[0x74, 0xc0, 0x80, 0x07, 0x80],    // an extension slice
		&[0x74, 0xc0, 0x80, 0x07, 0, 0, 2], // and a damaged one
		&[0x18, 0x80],                      // an unspecified type
	];
	for extra in units {
		let unit = annex_b(&[extra, &first, extra, &last, extra]);
		assert_eq!(source.after_idr(unit), [Fate::Out; 4], "{extra:x?}");
	}
	// Alone they are no picture.
	assert_eq!(fates(&[source.idr(), annex_b(&units)]), [Fate::Out, Fate::Empty]);
}

/// A PPS for an SVC or MVC extension names a subset SPS, whose ids are apart from the SPSs' and
/// which the base layer decodes without, so it costs only the slices naming it.
#[test]
fn a_pps_without_its_sps_costs_only_its_slices() {
	let source = Source::new();
	let [sps, pps] = source.sets();
	let orphan = |id| {
		let mut other = source.pps.clone();
		(other.id, other.sps_id) = (id, 1);
		let mut out = Vec::new();
		other.write(3, &mut out).unwrap();
		out
	};
	let unit = |id| {
		let sets = annex_b(&[&sps, &pps, &[0x6f, 0xc0, 0x80]]);
		[sets, orphan(id), source.picture(I, 0)].concat()
	};
	let units = [unit(1), source.picture(P, 1), unit(1)];
	assert_eq!(fates(&units), [Fate::Out; 3]);
	// In place of the one the slices name.
	let missing = Fate::Lost(Error::Missing);
	assert_eq!(
		fates(&[unit(0), source.picture(P, 1), unit(1)]),
		[missing, missing, Fate::Out]
	);
}

/// What the decoder never takes is told from damage, at the parameter set or the slice.
#[test]
fn unsupported_streams() {
	let unsupported = |err| Fate::Failed(decode::Error::Unsupported(err));
	let source = Source::new();
	// Slice data partitions A, B, and C.
	for type_ in 2..=4 {
		let partition = [&[0x60 | type_], &source.slice(P, 1, 0)[1..]].concat();
		assert_eq!(
			source.after_idr(annex_b(&[&partition])),
			[Fate::Out, unsupported(Error::Unsupported), REFERENCE, Fate::Out]
		);
	}
	// Interlaced, whose SPS parses, so its slices tell.
	let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
	let mbaff = std::fs::read(format!("{dir}/tests/data/mbaff_64x64_8f.h264")).unwrap();
	let nals = super::split(&mbaff);
	let units: Vec<_> = grouped(&nals).iter().map(|nals| annex_b(nals)).collect();
	assert_eq!(fates(&units), [unsupported(Error::Unsupported); 8]);
	// A 1920x1080 SPS understated as level 3 promotes to level 4 and parses.
	let mislabeled = SpsBuilder::new(Profile::Main, Level::L4).resolution(1920, 1080);
	let mut sps = Vec::new();
	mislabeled.build().unwrap().write(3, &mut sps).unwrap();
	// Past the start code, NAL header, profile_idc, and constraint flags.
	assert_eq!(std::mem::replace(&mut sps[7], Level::L3.value()), Level::L4.value());
	let parsed = Sps::parse(&sps[4..], sps.len()).unwrap();
	assert_eq!((parsed.level, parsed.effective_level()), (Level::L3, Ok(Level::L4)));
	let [_, pps] = source.sets();
	let unit = [sps, annex_b(&[&pps]), source.picture(I, 0)].concat();
	assert_eq!(
		source.after_idr(unit),
		[
			Fate::Out,
			Fate::Lost(Error::Incomplete),
			Fate::Lost(Error::Eof),
			Fate::Out
		]
	);
	// A parsed SPS whose frame size exceeds level 6.2 is a level error that recovers on the next IDR.
	let mut invalid = source.sps.clone();
	invalid.level = Level::L6_2;
	invalid.width_mbs = 1055;
	invalid.height_mbs = 133;
	let mut overlevel = Vec::new();
	invalid.write(3, &mut overlevel).unwrap();
	let [_, pps] = source.sets();
	let unit = [overlevel, annex_b(&[&pps]), source.picture(I, 0)].concat();
	assert_eq!(
		source.after_idr(unit),
		[
			Fate::Out,
			Fate::Failed(decode::Error::Unsupported(Error::Level)),
			Fate::Lost(Error::Missing),
			Fate::Out,
		]
	);
	// A level above the default maximum, which the stream may come back from.
	for (level, fate) in [(Level::L5_2, Fate::Out), (Level::L6, unsupported(Error::MaxLevel))] {
		let big = Source::with_profile(Profile::High, level);
		let units = [source.idr(), big.idr(), big.picture(P, 1), source.idr()];
		assert_eq!(fates(&units), [Fate::Out, fate, fate, Fate::Out]);
	}
	let mut config = Config::default();
	assert_eq!((config.max_level, config.reorder), (Level::L5_2, None));
	config.max_level = Level::L6_2;
	let mut decoder = Decoder::with_config(config);
	let big = Source::with_profile(Profile::High, Level::L6_2);
	assert_eq!(decoder.decode_access_unit(&big.idr(), 0).unwrap().lost, None);
	assert!(decoder.next_picture().is_some());
}

/// Bytes that don't open with a start code are no access unit, rather than one of no picture.
#[test]
fn refuses_what_is_not_annex_b() {
	let source = Source::new();
	let [sps, _] = source.sets();
	let mut prefixed = vec![0, 0, 0, sps.len() as u8];
	prefixed.extend_from_slice(&sps);
	let headless = &source.picture(P, 1)[4..];
	for unit in [&[][..], &[0; 8], &[0, 1, 9, 0x10], &prefixed, headless] {
		assert_eq!(
			source.after_idr(unit.to_vec()),
			[
				Fate::Out,
				Fate::Failed(decode::Error::Stream(Error::NoStartCode)),
				REFERENCE,
				Fate::Out
			],
			"{unit:x?}"
		);
	}
	// Three-byte start codes, and more zeros than one needs, are both fine.
	let short = source.picture(P, 1).split_off(1);
	assert_eq!(source.after_idr(short.clone()), [Fate::Out; 4]);
	assert_eq!(source.after_idr([&[0; 9], &short[..]].concat()), [Fate::Out; 4]);
}

/// A recovery point SEI message goes with the picture after it, even one whose slice header is
/// too damaged to read, so the next I picture isn't taken for the recovery point.
#[test]
fn a_lost_recovery_point_starts_nothing() {
	let source = Source::new();
	let intra = |frame_num| [0, 1].map(|mb| source.slice(I, frame_num, mb));
	let recovery = |[first, last]: [Vec<u8>; 2]| annex_b(&[&RECOVERY, &first, &last]);
	let units = |recovery: Vec<u8>| {
		let [first, last] = intra(3);
		fates(&[source.idr(), recovery, annex_b(&[&first, &last]), source.picture(P, 4)])
	};
	assert_eq!(units(recovery(intra(2))), [Fate::Out; 4]);

	let mut damaged = intra(2);
	for nal in &mut damaged {
		nal.splice(1.., [0, 0, 2, 0x80]);
	}
	let fates = units(recovery(damaged));
	assert!(matches!(fates[1], Fate::Lost(_)), "{fates:?}");
	assert_eq!(fates[2..], [Fate::Out, REFERENCE]);
}

/// Fed a NAL unit at a time, a picture another cuts off is reported by its own tag, by the unit
/// that starts the other, or by the next when that one fails too.
#[test]
fn units_report_the_picture_they_cut_off() {
	let source = Source::new();
	let [sps, pps] = source.sets();
	let mut decoder = Decoder::new();
	let mut send = |tag, nal: &[u8]| {
		let result = decoder.unit(tag).finish_with(nal);
		let out: Vec<_> = std::iter::from_fn(|| decoder.next_picture().map(|p| p.tag())).collect();
		(result, out)
	};
	let lost = |tag, error| Err(decode::Error::PictureLoss { tag, error });
	for nal in [&sps, &pps, &source.slice(I, 0, 0)] {
		assert_eq!(send(0, nal), (Ok(()), vec![]));
	}
	assert_eq!(send(0, &source.slice(I, 0, 1)), (Ok(()), vec![0]));
	// Picture 1 misses its last slice. Picture 2 starts another sequence, and decodes.
	assert_eq!(send(1, &source.slice(P, 1, 0)), (Ok(()), vec![]));
	assert_eq!(send(2, &source.slice(I, 0, 0)), (lost(1, Error::Incomplete), vec![]));
	assert_eq!(send(2, &source.slice(I, 0, 1)), (Ok(()), vec![2]));
	// Picture 3 does too, and 4 needs it.
	assert_eq!(send(3, &source.slice(P, 1, 0)), (Ok(()), vec![]));
	assert_eq!(send(4, &source.slice(P, 2, 0)), (lost(4, Error::Reference), vec![]));
	assert_eq!(send(5, &[9, 0x10]), (lost(3, Error::Incomplete), vec![]));
	assert_eq!(send(6, &[9, 0x10]), (Ok(()), vec![]));
	// The flush reports one no later unit did.
	send(7, &source.slice(I, 0, 0)).0.unwrap();
	assert_eq!(decoder.flush(), Some(7));
	assert_eq!(decoder.flush(), None);
}

#[test]
fn incremental_slice_header_matches_whole_unit() {
	fn decode(incremental: bool) -> (Result<(), decode::Error>, Option<u64>) {
		let source = Source::new();
		let [sps, pps] = source.sets();
		let mut decoder = Decoder::new();
		decoder.unit(0).finish_with(&sps).unwrap();
		decoder.unit(0).finish_with(&pps).unwrap();
		decoder.unit(0).finish_with(&source.slice(I, 0, 0)).unwrap();
		let nal = [0x65, 0xb8, 0x40, 0x80];
		let mut unit = decoder.unit(1);
		let result = if incremental {
			unit.push(&nal).and_then(|()| unit.finish())
		} else {
			unit.finish_with(&nal)
		};
		(result, decoder.flush())
	}

	assert_eq!(decode(true), decode(false));
}

/// Each error names what it is about, and its cause as its source, once.
#[test]
fn errors_name_their_cause() {
	use std::error::Error as _;
	let lost = decode::Error::PictureLoss {
		tag: 7,
		error: Error::Reference,
	};
	assert_eq!(lost.to_string(), "picture 7 is lost");
	assert_eq!(
		format!("{lost:#}"),
		"picture 7 is lost: missing or excess reference picture"
	);
	for err in [
		lost,
		decode::Error::Stream(Error::Reference),
		decode::Error::Unsupported(Error::Reference),
	] {
		assert_eq!(err.source().unwrap().downcast_ref(), Some(&Error::Reference));
	}
}
