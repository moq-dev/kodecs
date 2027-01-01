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
	let mut clock = Clock::<()>::default();
	clock.intake.hold(STAGING_BYTES_MAX, 0, STAGING_BYTES_MAX).unwrap();
	let mut cut = Cut::new();
	cut.advance();
	let mut input = Cursor {
		payload: bytes::Bytes::from_static(&NULL_PACKET),
		keyframe: false,
		arrived: now,
		read: now,
		attached: None,
		cut,
		after_loss: false,
	};
	assert!(matches!(
		clock.enqueue(&mut input, NULL_PACKET.len() as u64),
		Err(Error::Limit(crate::LimitKind::ReleaseClockBuffer))
	));
}

/// A PAT of `version` listing `programs`, as packets.
fn pat(version: u8, programs: &[(u16, u16)]) -> Vec<u8> {
	let pat = psi::Pat {
		transport_stream_id: 1,
		programs: programs
			.iter()
			.map(|&(program_number, pid)| psi::Association {
				program_number,
				pmt_pid: Pid(pid),
			})
			.collect(),
	};
	let version = crate::packet::VersionNumber::from_u8(version).unwrap();
	let mut out = Vec::new();
	crate::write::section_packets(&mut out, Pid::PAT, &psi::encode_pat(&pat, version).unwrap(), false).unwrap();
	out
}

/// A PMT of program 1 on PID 256, clocked by PID 101, as packets.
fn pmt() -> Vec<u8> {
	let table = psi::Pmt {
		program_number: 1,
		pcr_pid: Some(Pid(101)),
		program_info: Vec::new(),
		streams: Vec::new(),
	};
	let table = psi::encode_pmt(&table, crate::packet::VersionNumber::default()).unwrap();
	let mut out = Vec::new();
	crate::write::section_packets(&mut out, Pid(256), &table, false).unwrap();
	out
}

/// `packet` as the next on its PID.
fn next(mut packet: Vec<u8>, cc: u8) -> Vec<u8> {
	packet[3] = packet[3] & 0xf0 | cc;
	packet
}

fn read(bytes: &[u8]) -> Input {
	Input::new(bytes::Bytes::copy_from_slice(bytes), Instant::now(), ())
}

#[test]
fn an_invalid_pmt_pid_is_refused_rather_than_probed_past() {
	for pid in [Pid::PAT.0, Pid::NULL.0] {
		for (program, programs) in [
			(None, &[(0, 16), (1, pid), (2, 257)][..]),
			(Some(1), &[(2, 257), (1, pid)]),
		] {
			let mut clock = Clock::default();
			clock.declare(None, program).unwrap();
			let table = pat(0, programs);
			// The same table again is refused again, not taken as one already followed.
			for cc in 0..2 {
				let refused = clock.push(read(&next(table.clone(), cc)));
				assert!(matches!(refused, Err(Error::Malformed(_))));
			}
			assert!(clock.is_empty());
			assert_eq!(
				clock.intake.probed(),
				clock.intake.offset(),
				"a refused read was probed"
			);
		}
	}
	// A declared PCR PID needs no tables.
	let mut clock = Clock::default();
	clock.declare(Some(Pid(101)), None).unwrap();
	clock.push(read(&pat(0, &[(1, 0)]))).unwrap();
}

/// Without a program selected the clock follows the PAT's first, as a whole multiplex is released on.
#[test]
fn the_first_of_several_programs_is_followed() {
	let mut clock = Clock::default();
	// Program 2's entry is not followed, so it need not be usable.
	let tables = [pat(0, &[(0, 16), (1, 256), (2, 0)]), pmt()].concat();
	clock.push(read(&tables)).unwrap();
	assert_eq!(clock.pid(), Some(Pid(101)));
}

#[test]
fn a_pat_turning_invalid_loses_no_packets() {
	let pcr = |ticks| adaptation_packet(Pid(101), Some(ticks)).to_vec();
	let mut clock = Clock::default();
	clock
		.push(read(&[pat(0, &[(1, 256)]), pmt(), pcr(0), pcr(270_000)].concat()))
		.unwrap();
	while clock.next(false).unwrap().is_some() {}
	let before = clock.held().map(|(_, run)| run.len()).sum::<usize>();
	let more = [NULL_PACKET.to_vec(), next(pat(1, &[(1, 0)]), 1), pcr(540_000)].concat();
	clock.push(read(&more)).unwrap();
	assert!(matches!(clock.next(false), Err(Error::Malformed(_))));
	assert_eq!(
		clock.held().map(|(_, run)| run.len()).sum::<usize>(),
		before + more.len()
	);
}
