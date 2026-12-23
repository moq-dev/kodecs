use super::*;

#[test]
fn a_gigabit_paces_the_sender() {
	let ms = Duration::from_millis;
	let start = Instant::ZERO;
	let mut control = SenderCongestionControl::default();

	// initialize statistics
	control.on_input(start, PacketCount(0), ByteCount(0));

	for n in 1..100 {
		control.on_input(start.saturating_add(ms(n)), PacketCount(2), ByteCount(2_000));
	}
	let snd_period = control.on_input(start.saturating_add(ms(1001)), PacketCount(0), ByteCount(0));

	assert_eq!(snd_period, Some(Duration::from_micros(8)));
}
