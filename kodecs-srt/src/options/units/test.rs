use super::*;

/// Dividing by an empty rate yields nothing rather than panicking, and products saturate.
#[test]
fn zero_divisors_and_overflow() {
	assert_eq!(DataRate(1500) / PacketRate(0), PacketSize(0));
	assert_eq!(DataRate(0).period(PacketSize(1316)), None);
	assert_eq!(
		DataRate(1).period(PacketSize(u64::MAX)),
		Some(Duration::from_micros(u64::MAX))
	);
}

#[test]
fn packet_period_from_data_rate_and_packet_size() {
	assert_eq!(
		DataRate(20_000).period(PacketSize(500)),
		Some(Duration::from_millis(25))
	);
}
