//! `decode::Config`: the reorder hint applies only to a stream that states no depth, and an SPS
//! above the maximum level is refused, along with what names it.

use kodecs_h264::decode::Config;
use kodecs_h264::{Decoder, Error, Level, NaluType, Parser, Sps, Unit, split_annex_b};

/// 5 pictures under picture order count type 0, whose VUI states a depth of 0.
const FORWARD: &str = "main_poc0_64x64_pattern_5f.h264";
/// 30 pictures with B pictures.
const REORDERED: &str = "bframes_64x64_pattern_30f.h264";

/// A fixture's NAL units, its SPS changed by `edit`.
fn stream(name: &str, edit: impl Fn(&mut Sps)) -> Vec<Vec<u8>> {
	let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
	let data = std::fs::read(format!("{dir}/tests/data/{name}")).unwrap();
	let mut parser = Parser::new(data.len());
	let mut rest = &data[..];
	let mut nals = Vec::new();
	while let Some(nal) = split_annex_b(&mut rest, data.len()).unwrap() {
		if NaluType::new(nal[0]) != NaluType::Sps {
			nals.push(nal.to_vec());
			continue;
		}
		let Unit::Sps(sps) = parser.parse(nal).unwrap() else {
			panic!("{name}: an SPS");
		};
		let mut sps = Sps::clone(&sps);
		edit(&mut sps);
		let mut out = Vec::new();
		sps.write(3, &mut out).unwrap();
		nals.push(split_annex_b(&mut &out[..], out.len()).unwrap().unwrap().to_vec());
	}
	nals
}

/// Leaves the stream's reorder depth unstated.
fn unstated(sps: &mut Sps) {
	sps.vui.as_mut().unwrap().restriction = None;
}

/// The units each picture came from and was out by, in output order, and the errors.
type Decoded = (Vec<(usize, usize)>, Vec<Error>);

fn decode(nals: &[Vec<u8>], reorder: Option<u8>) -> Decoded {
	let mut config = Config::default();
	config.reorder = reorder;
	let mut decoder = Decoder::with_config(config);
	let (mut pictures, mut errors) = (Vec::new(), Vec::new());
	for (at, nal) in nals.iter().enumerate() {
		errors.extend(decoder.unit(at as u64).finish_with(nal).err());
		while let Some(picture) = decoder.next_picture() {
			pictures.push((picture.tag() as usize, at));
		}
	}
	errors.extend(decoder.flush().err());
	while let Some(picture) = decoder.next_picture() {
		pictures.push((picture.tag() as usize, nals.len()));
	}
	(pictures, errors)
}

/// The longest any picture waited, in units.
fn wait((pictures, _): &Decoded) -> usize {
	pictures.iter().map(|(tag, out)| out - tag).max().unwrap()
}

fn tags((pictures, _): &Decoded) -> Vec<usize> {
	pictures.iter().map(|(tag, _)| *tag).collect()
}

#[test]
fn hint_ends_the_wait() {
	let nals = stream(FORWARD, unstated);
	let held = decode(&nals, None);
	let hinted = decode(&nals, Some(0));
	assert!(wait(&held) > 0, "without a depth, pictures wait: {held:?}");
	assert_eq!((wait(&hinted), &hinted.1), (0, &vec![]), "{hinted:?}");
	assert_eq!((hinted.0.len(), tags(&hinted)), (5, tags(&held)));
}

#[test]
fn stated_depth_wins() {
	let stated = decode(&stream(FORWARD, |_| ()), Some(16));
	assert_eq!((stated.0.len(), wait(&stated)), (5, 0), "{stated:?}");
}

/// The true depth outputs a stream with B pictures in order, sooner; one below it drops the
/// pictures that come too late.
#[test]
fn hint_against_true_depth() {
	let whole = decode(&stream(REORDERED, |_| ()), None);
	let order = tags(&whole);
	let depth = (0..order.len())
		.map(|at| order[at..].iter().filter(|&&tag| tag < order[at]).count())
		.max()
		.unwrap();
	assert!(depth > 0, "the fixture reorders");

	let nals = stream(REORDERED, unstated);
	let held = decode(&nals, None);
	let hinted = decode(&nals, Some(depth as u8));
	assert_eq!((tags(&held), tags(&hinted)), (order.clone(), order));
	assert_eq!(hinted.1, []);
	assert!(wait(&hinted) < wait(&held), "{hinted:?} against {held:?}");

	let low = decode(&nals, Some(depth as u8 - 1));
	assert!(
		!low.1.is_empty() && low.1.iter().all(|&err| err == Error::Order),
		"{low:?}"
	);
	assert_eq!(low.0.len() + low.1.len(), held.0.len());
}

fn with_max(max_level: Level) -> Decoder {
	let mut config = Config::default();
	config.max_level = max_level;
	Decoder::with_config(config)
}

/// A refused SPS still replaces the one of its id, so its slices are refused with it rather than
/// decoded against the old one, until one within the maximum arrives.
#[test]
fn refuses_levels_above_the_maximum() {
	let allowed = stream(FORWARD, |sps| sps.level = Level::L4_1);
	let above = stream(FORWARD, |sps| sps.level = Level::L4_2);
	let sps = allowed
		.iter()
		.position(|nal| NaluType::new(nal[0]) == NaluType::Sps)
		.unwrap();
	let mut decoder = with_max(Level::L4_1);
	let mut run = |nals: &[Vec<u8>]| {
		let mut pictures = 0;
		let mut errors = Vec::new();
		for nal in nals {
			errors.push(decoder.unit(0).finish_with(nal).err());
			while decoder.next_picture().is_some() {
				pictures += 1;
			}
		}
		(pictures, errors)
	};
	let (pictures, errors) = run(&allowed);
	assert!(pictures == 5 && errors.iter().all(Option::is_none), "{errors:?}");
	let (pictures, errors) = run(&above);
	assert_eq!((pictures, errors[sps]), (0, Some(Error::MaxLevel)));
	for (nal, err) in above.iter().zip(&errors) {
		if matches!(NaluType::new(nal[0]), NaluType::Slice | NaluType::SliceIdr) {
			assert_eq!(*err, Some(Error::MaxLevel));
		}
	}
	assert_eq!(run(&allowed).0, 5);
}

/// Level 1b falls between 1 and 1.1 in both its codings, and a level Table A-1 lacks counts as
/// 6.2, whose limits the parser holds it to.
#[test]
fn orders_levels() {
	// profile_idc, the constraint flags, and level_idc of an SPS the parser takes at any of them.
	let refused = |profile: u8, flags: u8, level: u8, max: Level| {
		let mut nal = stream("seq_64x64_pattern_5f.h264", |_| ()).swap_remove(0);
		assert_eq!(NaluType::new(nal[0]), NaluType::Sps);
		nal[1..4].copy_from_slice(&[profile, flags, level]);
		match with_max(max).unit(0).finish_with(&nal) {
			Ok(()) => false,
			Err(Error::MaxLevel) => true,
			Err(err) => panic!("{err}"),
		}
	};
	const SET3: u8 = 0x10;
	for (max, l1, l1b, l1_1) in [
		(Level::L1, false, true, true),
		(Level::L1B, false, false, true),
		(Level::L1_1, false, false, false),
	] {
		assert_eq!(refused(66, 0xc0, 10, max), l1, "1 under {max:?}");
		assert_eq!(refused(66, 0xc0 | SET3, 11, max), l1b, "1b under {max:?}");
		assert_eq!(refused(66, 0xc0, 11, max), l1_1, "1.1 under {max:?}");
	}
	// A level_idc of 9 names 1b only in the High profiles.
	for level in [9, 45, 255] {
		assert!(refused(66, 0xc0, level, Level::L6_1), "{level}");
		assert!(!refused(66, 0xc0, level, Level::L6_2), "{level}");
	}
}
