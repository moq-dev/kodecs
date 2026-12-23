use super::*;

/// A codec's frame is matched to its input by this value, so it must survive the trip.
#[test]
fn whole_microseconds_round_trip() {
	for duration in [
		Duration::ZERO,
		Duration::from_micros(999_999),
		Duration::from_micros(12_345_678),
	] {
		let timestamp = Timestamp::try_from(duration).unwrap();
		assert!((0..1_000_000).contains(&timestamp.usec), "{timestamp:?}");
		assert_eq!(Duration::try_from(timestamp), Ok(duration));
	}
	let past = Timestamp::try_from(Duration::from_nanos(1_999)).unwrap();
	assert_eq!(past, Timestamp { sec: 0, usec: 1 });
}

/// A driver may leave anything in either field.
#[test]
fn what_is_no_duration_is_refused() {
	for (sec, usec) in [(-1, 0), (0, -1)] {
		assert!(Duration::try_from(Timestamp { sec, usec }).is_err());
	}
	let long = Duration::try_from(Timestamp {
		sec: 0,
		usec: 5_000_000,
	});
	assert_eq!(long, Ok(Duration::from_secs(5)));
	assert!(Timestamp::try_from(Duration::MAX).is_err());
}
