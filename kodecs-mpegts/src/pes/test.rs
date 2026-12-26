use crate::packet::Pid;
#[test]
fn section_retention_budget_counts_units_and_rolls_back_failed_reservations() {
	let staging = std::sync::Arc::<super::Staging>::default();
	let mut held = super::Retained::new(staging.clone());
	held.grow(10, super::STAGING_UNITS_MAX).unwrap();
	assert!(matches!(
		held.grow(100, 1),
		Err(crate::Error::Limit(crate::LimitKind::StagedUnits))
	));
	assert_eq!(staging.bytes.load(super::Ordering::Relaxed), 10);
	assert_eq!(staging.units.load(super::Ordering::Relaxed), super::STAGING_UNITS_MAX);
	held.clear();
	assert_eq!(staging.bytes.load(super::Ordering::Relaxed), 0);
	assert_eq!(staging.units.load(super::Ordering::Relaxed), 0);
}

#[test]
fn staging_byte_limit_is_matchable() {
	let staging = std::sync::Arc::<super::Staging>::default();
	let mut held = super::Retained::new(staging);
	held.grow(super::STAGING_BYTES_MAX, 0).unwrap();
	assert!(matches!(
		held.grow(1, 0),
		Err(crate::Error::Limit(crate::LimitKind::StagedBytes))
	));
}

#[test]
fn one_budget_follows_sections_split_pes_and_emitted_pictures() {
	use crate::clock::{Pcr, ProgramClock};
	use crate::pes::{Carriage, Header, Pes, STAGING_UNITS_MAX, Sections, Staging};
	use crate::video::{Assembly, Codec};
	use std::sync::Arc;
	let budget = Arc::<Staging>::default();
	let mut clock = ProgramClock::default();
	clock.pcr(Pcr::new(27, 0, 1, std::time::Instant::now()));
	let mut sections = Sections::new(budget.clone());
	let mut bytes = Vec::new();
	crate::write::section_packets(&mut bytes, Pid(17), &[0x80, 0x30, 0], false).unwrap();
	let first = sections
		.push(
			bytes.as_slice().try_into().unwrap(),
			crate::health::Continuation::Contiguous,
			188,
			Some(&clock),
		)
		.unwrap();
	assert_eq!(budget.usage(), (3, 1));
	let mut header = Header::new(budget.clone(), None);
	assert!(header.push(&[0, 0, 1]).unwrap().is_none());
	assert_eq!(budget.usage().0, 6);
	let start = header
		.push(&[0xe0, 0, 0, 0x80, 0, 0, 0, 0, 0, 1, 0x65, 0x80])
		.unwrap()
		.unwrap();
	let mut pes = Pes::start(budget.clone(), &start, Some(90_000), Carriage::Payload).unwrap();
	let mut assembly = Assembly::new(Codec::Avc);
	assembly.push(pes.split().unwrap()).unwrap();
	pes.push(&[0x21]).unwrap();
	assembly.push(pes).unwrap();
	let unit = assembly.next(true).unwrap().unwrap();
	assert_eq!(unit.pts, Some(crate::video::Timestamp::Ticks(90_000)));
	assert_eq!(budget.usage(), (3 + unit.data.len(), 2));
	let mut occupied = super::Retained::new(budget.clone());
	occupied.grow(0, STAGING_UNITS_MAX - 2).unwrap();
	assert!(Pes::start(budget.clone(), &start, None, Carriage::Whole(clock.span(376).unwrap())).is_err());
	// The PES carrying a clock anchor must be able to release the waiting queue.
	let anchor = Pes::start(budget.clone(), &start, Some(90_000), Carriage::Payload).unwrap();
	drop((anchor, occupied, unit, first));
	assert_eq!(budget.usage(), (0, 0));
}

/// A caller spreading a split PES's arrival needs the length the whole PES declared, which every
/// fragment reports and an unsplit or unbounded PES does not.
#[test]
fn split_fragments_report_the_length_their_pes_declared() {
	use crate::pes::{Carriage, Header, Pes, Staging};
	let budget = std::sync::Arc::<Staging>::default();
	let start = |length: u8, data: &[u8]| {
		let mut header = Header::new(budget.clone(), None);
		let bytes = [&[0, 0, 1, 0xe0, 0, length, 0x80, 0, 0], data].concat();
		let start = header.push(&bytes).unwrap().unwrap();
		Pes::start(budget.clone(), &start, None, Carriage::Payload).unwrap()
	};
	let mut bounded = start(3 + 5, &[1, 2]);
	assert_eq!(bounded.split_from(), None);
	let first = bounded.split().unwrap();
	bounded.push(&[3, 4]).unwrap();
	let second = bounded.split().unwrap();
	bounded.push(&[5]).unwrap();
	let fragments = [first, second, bounded];
	assert!(fragments.iter().all(|pes| pes.split_from() == Some(5)));
	assert_eq!(fragments.map(Pes::into_data).concat(), [1, 2, 3, 4, 5]);

	let mut unbounded = start(0, &[1]);
	assert_eq!(unbounded.split().unwrap().split_from(), None);
}
