use super::*;
use crate::write::{NULL_PACKET, adaptation_packet};

#[test]
fn runs_keep_their_input_times_and_pid_across_wrap() {
	let mut clock = Clock::default();
	clock.declare(Some(Pid(101)), None).unwrap();
	let arrived = Instant::now();
	let read = arrived + Duration::from_millis(9);
	let input = |bytes: Vec<u8>, attached| Input {
		read,
		keyframe: true,
		..Input::new(bytes.into(), arrived, attached)
	};
	assert!(matches!(
		clock.push(input(vec![0x47; 189], "short")),
		Err(Error::InvalidObject)
	));
	let first = adaptation_packet(Pid(101), Some(PCR_WRAP - 270_000));
	let second = adaptation_packet(Pid(101), Some(270_000));
	let bytes = [first, NULL_PACKET, second].concat();
	clock.push(input(bytes.clone(), "both")).unwrap();
	let run = clock.next(false).unwrap().unwrap();
	assert_eq!((run.arrived, run.read, run.pcr_pid), (arrived, read, Some(Pid(101))));
	assert!(run.keyframe);
	assert_eq!(run.attached, Some("both"));
	let held: Vec<_> = clock.held().collect();
	assert_eq!(held, [(Some(run.timestamp + Duration::from_millis(20)), &bytes[376..])]);
	assert_eq!(run.payload.as_ref(), &bytes[..376]);

	let tail = clock.next(false).unwrap().unwrap();
	assert_eq!(tail.timestamp - run.timestamp, Duration::from_millis(20));
	assert_eq!((tail.arrived, tail.read, tail.pcr_pid), (arrived, read, Some(Pid(101))));
	assert_eq!(tail.payload.as_ref(), &bytes[376..]);
	assert!(!tail.keyframe);
	assert_eq!(tail.attached, None);
	assert_eq!(clock.restarts(), 0);
	clock.push(input(NULL_PACKET.to_vec(), "last")).unwrap();
	assert_eq!(clock.held().collect::<Vec<_>>(), [(None, &NULL_PACKET[..])]);
	assert!(clock.next(false).unwrap().is_none());
	assert_eq!(clock.held().collect::<Vec<_>>(), [(None, &NULL_PACKET[..])]);
	clock.finish().unwrap();
	let eof = clock.next(false).unwrap().unwrap();
	assert_eq!(eof.timestamp - tail.timestamp, Duration::from_millis(10));
	assert_eq!(eof.attached, Some("last"));
	assert_eq!(eof.payload.as_ref(), &NULL_PACKET);
	assert!(clock.is_empty());
}

#[test]
fn one_packet_reads_reach_the_next_table_or_clock_at_high_rates() {
	let now = Instant::now();
	for pid in [None, Some(Pid(101))] {
		let mut clock = Clock::default();
		clock.declare(pid, None).unwrap();
		for _ in 0..6650 {
			clock
				.push(Input::new(bytes::Bytes::from_static(&NULL_PACKET), now, ()))
				.unwrap();
			assert!(clock.next(false).unwrap().is_none());
		}
	}
}

#[test]
fn staging_between_pcr_samples_reports_its_limit() {
	let now = Instant::now();
	let mut clock = Clock::<()> {
		pending_bytes: STAGING_BYTES_MAX as u64,
		..Clock::default()
	};
	let mut input = Cursor {
		payload: bytes::Bytes::from_static(&NULL_PACKET),
		keyframe: false,
		arrived: now,
		read: now,
		attached: None,
		from: 0,
		cursor: NULL_PACKET.len(),
		after_loss: false,
	};
	assert!(matches!(
		clock.enqueue(&mut input, NULL_PACKET.len() as u64),
		Err(Error::Limit(crate::LimitKind::ReleaseClockBuffer))
	));
}
