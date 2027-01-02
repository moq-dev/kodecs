//! Differential tests against the pre-port Rust algorithms. Generate streams
//! of complete and damaged NALs so both accept and reject paths get exercised.

use super::*;
use std::collections::BTreeMap;

pub(super) fn draw(seed: &mut u32) -> usize {
	*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
	(*seed >> 8) as usize
}

#[test]
fn config_and_windows() {
	for w in [0, 1, 2, 320, 65536, 2147483646, 2147483648, usize::MAX] {
		for h in [0, 1, 2, 240, 65536, 2147483646, 2147483648, usize::MAX] {
			let expected = (w.checked_mul(h))
				.filter(|_| [w, h].iter().all(|&d| d != 0 && d <= i32::MAX as usize && d % 2 == 0))
				.and_then(|y| y.checked_add(y / 2))
				.filter(|&len| len <= isize::MAX as usize);
			assert_eq!(crate::config::frame_len(w, h), expected.ok_or(Error::Dimensions));
		}
	}
	let mut seed = 7;
	for _ in 0..if cfg!(miri) { 32 } else { 4096 } {
		let (profile, tuned) = if draw(&mut seed) & 1 == 0 {
			(Profile::H264Main, 25u8)
		} else {
			(Profile::H265Main, 23)
		};
		let fps = (draw(&mut seed) as u32 + 1, seed.max(1));
		let bitrate = draw(&mut seed) as u32 + 1;
		let mut cfg = config(profile, 16, 16, fps, bitrate).unwrap();
		let mut qp = || (!draw(&mut seed).is_multiple_of(3)).then_some((draw(&mut seed) % 54) as u8);
		cfg.rate.min_qp = qp();
		cfg.rate.max_qp = qp();
		let min = draw(&mut seed) & 1 == 0;
		let max = draw(&mut seed) & 1 == 0;
		let range = cfg.rate.min_qp.unwrap_or(0)..=cfg.rate.max_qp.unwrap_or(51);
		let actual = cfg.resolve(min, max);
		if range.is_empty() || *range.end() > 51 {
			assert_eq!(actual, Err(Error::Quantizer));
			continue;
		}
		let applied = actual.unwrap();
		let ceiling = cfg.rate.max_qp.filter(|_| max);
		let floor = cfg.rate.min_qp.unwrap_or(tuned.min(ceiling.unwrap_or(51)));
		assert_eq!(
			(applied.rate.min_qp, applied.rate.max_qp),
			(min.then_some(floor), ceiling)
		);
		let burst = 5.0 * f64::from(fps.1) / f64::from(fps.0);
		assert_eq!(
			applied.limits(),
			Some([burst, 1.0].map(|s| (f64::from(bitrate) * s / 8.0, s)))
		);
	}
}

#[test]
fn reorder_matches_rust() {
	let mut seed = 1;
	let mut held = Vec::new();
	let mut last = None;
	let mut order = order::Order::new();
	let mut submitted = None;
	for id in 0..if cfg!(miri) { 80 } else { 10000 } {
		let time = match draw(&mut seed) % 20 {
			0 => u64::MAX,
			t => t as u64,
		};
		let depth = draw(&mut seed) % 17;
		let latest = held.last().map(|&(pts, _)| pts).or(last);
		assert_eq!(submitted, latest);
		assert_eq!(
			api::submitted(submitted, time, true),
			(time, latest.is_some_and(|t| time < t))
		);
		if draw(&mut seed).is_multiple_of(37) {
			assert_eq!(order.restart(), held.drain(..).map(|(_, v)| v).collect::<Vec<_>>());
			last = None;
			submitted = None;
		}
		submitted = Some(api::submitted(submitted, time, false).0);
		let expected = if last.is_some_and(|t| time < t) {
			vec![id]
		} else {
			let at = held.partition_point(|&(pts, _)| pts <= time);
			held.insert(at, (time, id));
			let ready = held.len().saturating_sub(depth);
			if ready > 0 {
				last = Some(held[ready - 1].0);
			}
			held.drain(..ready).map(|(_, v)| v).collect()
		};
		assert_eq!(order.push(time, id, depth), expected);
	}
	assert_eq!(order.finish(), held.into_iter().map(|(_, v)| v).collect::<Vec<_>>());
}

#[test]
fn sessions_and_leading_pictures() {
	let mut seed = 4;
	let mut state = api::Rasl {
		skip: false,
		ended: false,
	};
	let (mut skip, mut ended) = (false, false);
	for _ in 0..if cfg!(miri) { 48 } else { 4096 } {
		let bits = draw(&mut seed);
		let (active, restart) = (bits & 1 != 0, bits & 2 != 0);
		let kind = bits >> 4 & 7;
		let unit = api::Picture {
			present: kind != 0,
			keyframe: (1..=3).contains(&kind),
			bla: kind == 1,
			cra: kind == 2,
			rasl: kind == 4,
			before: bits & 4 != 0,
			after: bits & 8 != 0,
		};
		ended |= unit.before;
		if unit.keyframe {
			skip = unit.bla || (unit.cra && (!active || restart || ended));
		}
		if unit.present {
			ended = false;
		}
		ended |= unit.after;
		let action = match (unit.present && !(skip && unit.rasl), active, unit.keyframe) {
			(false, _, _) => api::Action::Ignore,
			(_, true, _) => api::Action::Submit,
			(_, _, true) => api::Action::Open,
			_ => api::Action::NeedKey,
		};
		assert_eq!(api::advance(&mut state, unit, active, restart), action);
		assert_eq!((state.skip, state.ended), (skip, ended));
	}
}

#[test]
fn catalog_updates() {
	// A different SPS with its own PPSs discards the old PPS map. The
	// independent BTreeMap also orders all retained IDs for the comparison.
	let mut seed = 23;
	for codec in [Codec::H264, Codec::H265] {
		let mut sets = ParameterSets::new(codec);
		let mut pps = BTreeMap::new();
		let mut sequence = None;
		let vps: &[&[u8]] = if codec == Codec::H265 { &[&[64, 1, 1]] } else { &[] };
		sets.update(ParameterSets::from_nals(codec, vps.iter().copied()).unwrap())
			.unwrap();
		for _ in 0..if cfg!(miri) { 10 } else { 500 } {
			let mut nals = Vec::new();
			let old = (sequence.clone(), pps.clone());
			let count = draw(&mut seed) % 5;
			if sequence.is_none() || draw(&mut seed).is_multiple_of(4) {
				let mut sps = if codec == Codec::H265 { vec![66, 1] } else { vec![0x67] };
				sps.push(1 + (draw(&mut seed) % 4) as u8);
				if sequence.as_ref() != Some(&sps) && count > 0 {
					pps.clear();
				}
				sequence = Some(sps.clone());
				nals.push(sps);
			}
			let first = draw(&mut seed) % 4;
			for i in (first..first + count).rev() {
				let mut nal = if codec == Codec::H265 { vec![68, 1] } else { vec![0x68] };
				let id = i as u8 + 1;
				let len = 2 * id.ilog2() + 1;
				nal.extend([((id << 1) | 1) << (7 - len), 1 + (draw(&mut seed) % 3) as u8]);
				pps.insert(i, nal.clone());
				nals.push(nal);
			}
			let next = ParameterSets::from_nals(codec, nals.iter().map(Vec::as_slice)).unwrap();
			assert_eq!(sets.update(next), Ok(old.0 != sequence || old.1 != pps));
			if pps.is_empty() {
				assert_eq!(sets.ordered(), Err(Error::Bitstream("incomplete parameter sets")));
			} else {
				let expected = vps
					.iter()
					.copied()
					.chain(sequence.as_deref())
					.chain(pps.values().map(Vec::as_slice));
				assert!(sets.ordered().unwrap().into_iter().eq(expected));
			}
		}
	}
}
