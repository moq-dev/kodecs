use crate::packet::Pid;

#[test]
fn a_held_packet_is_graded_only_when_consumed() {
	let mut sync = super::Sync::default();
	let mut errors = super::Errors::default();
	let good = [0x47; 188];
	for _ in 0..super::SYNC_ACQUIRED {
		sync.routed(&good, 0, &mut errors);
		sync.drained(&good, 188, &mut errors);
	}
	let bad = [0; 188];
	sync.drained(&bad, 0, &mut errors);
	assert_eq!(errors.sync_byte_error, 0);
	sync.drained(&bad, 188, &mut errors);
	assert_eq!(errors.sync_byte_error, 1);
}

#[test]
fn adaptation_only_repeats_the_counter_without_advancing_it() {
	let mut mux = super::Multiplex::default();
	let mut clock: crate::packet::TsPacket = crate::write::adaptation_packet(Pid(42), Some(27));
	for cc in [14, 14, 15, 15] {
		clock[3] = 0x20 | cc;
		mux.packet(&clock);
	}
	clock[3] = 0x10;
	mux.packet(&clock);
	assert_eq!(mux.errors().totals().continuity_count_error, 1);
}
