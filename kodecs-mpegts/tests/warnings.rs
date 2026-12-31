//! What the crate warns of. `tracing` caches for the whole process whether anyone listens to a
//! callsite, so a parallel test that reaches one with no subscriber can silence it for the rest.
//! One subscriber serves the whole binary, hence a test of its own.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Once;
use std::time::{Duration, Instant};

use kodecs_mpegts::Error;
use kodecs_mpegts::damage::Log;
use kodecs_mpegts::demux::{Demux, Unclaimed};
use kodecs_mpegts::packet::{PACKET_SIZE, Pid, TsPacket, VersionNumber};
use kodecs_mpegts::psi::{Association, Pat, Pmt, encode_pat, encode_pmt};
use kodecs_mpegts::si::SI_PIDS;
use kodecs_mpegts::write::{NULL_PACKET, section_packets};
use tracing::{Event, Metadata, Subscriber, field::Field, span};

thread_local! {
	/// The warnings of the capture running on this thread, if any.
	static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Hands each warning to the capture of the thread that logs it.
struct Warnings;

impl Subscriber for Warnings {
	// Depends on the level alone, so `tracing` caches it as always or never.
	fn enabled(&self, metadata: &Metadata<'_>) -> bool {
		*metadata.level() == tracing::Level::WARN
	}

	fn event(&self, event: &Event<'_>) {
		let mut message = String::new();
		let mut counts = String::new();
		event.record(&mut |field: &Field, value: &dyn std::fmt::Debug| match field.name() {
			"message" => message = format!("{value:?}"),
			name @ ("count" | "errors" | "suppressed") => counts += &format!(" {name}={value:?}"),
			_ => {}
		});
		CAPTURED.with_borrow_mut(|captured| {
			if let Some(lines) = captured {
				lines.push(message + &counts);
			}
		});
	}

	fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
		span::Id::from_u64(1)
	}
	fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
	fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
	fn enter(&self, _: &span::Id) {}
	fn exit(&self, _: &span::Id) {}
}

/// Ends the thread's capture, even when it panics.
struct Capture;

impl Capture {
	fn start() -> Self {
		let previous = CAPTURED.replace(Some(Vec::new()));
		assert!(previous.is_none(), "captures do not nest");
		Self
	}
}

impl Drop for Capture {
	fn drop(&mut self) {
		CAPTURED.take();
	}
}

/// Each warning `run` logs: its message, then its counts. Call whatever may warn in here, so the
/// subscriber is in place before any callsite registers.
fn warnings(run: impl FnOnce()) -> Vec<String> {
	static INSTALL: Once = Once::new();
	INSTALL.call_once(|| {
		tracing::subscriber::set_global_default(Warnings).expect("no other global subscriber");
		tracing::callsite::rebuild_interest_cache();
	});
	let _capture = Capture::start();
	run();
	CAPTURED.take().expect("the capture is running")
}

fn pid(value: u16) -> Pid {
	Pid::new(value).unwrap()
}

/// How often damage is summarized.
const INTERVAL: Duration = Duration::from_secs(1);

#[test]
fn a_quiet_pid_starts_a_new_burst_between_summary_ticks() {
	let lines = warnings(|| {
		let mut now = Instant::now();
		let mut log = Log::default();
		let error = Error::Malformed("broken PES".into());
		log.record(pid(97), &error, now);
		now += INTERVAL / 2;
		log.record(pid(97), &error, now);
		now += INTERVAL / 2;
		log.flush(now);
		// This PID is quiet for a full interval before the next global summary tick.
		now += INTERVAL / 2;
		log.record(pid(97), &error, now);
	});
	assert_eq!(
		lines,
		[
			"dropped a damaged TS unit count=1",
			"TS damaged-unit summary count=1",
			"dropped a damaged TS unit count=1",
		]
	);
}

#[test]
fn a_continuous_burst_logs_one_summary_per_interval() {
	let lines = warnings(|| {
		let mut now = Instant::now();
		let mut log = Log::default();
		let error = Error::Malformed("broken PES".into());
		log.record(pid(97), &error, now);
		for _ in 0..4 {
			now += INTERVAL / 2;
			log.record(pid(97), &error, now);
		}
	});
	assert_eq!(
		lines,
		[
			"dropped a damaged TS unit count=1",
			"TS damaged-unit summary count=1",
			"TS damaged-unit summary count=2",
			"TS damaged-unit summary count=1",
		]
	);
}

#[test]
fn fixed_claims_follow_si_capture_and_only_the_first_drop_warns() {
	let pid = pid(0x0100);
	for si in [false, true] {
		assert!(Unclaimed::fixed(Pid::PAT, si));
		assert!(Unclaimed::fixed(Pid::NULL, si));
		assert!(!Unclaimed::fixed(pid, si));
		for &service in SI_PIDS {
			assert_eq!(Unclaimed::fixed(service, si), si);
		}
	}
	let mut unclaimed = Unclaimed::default();
	let lines = warnings(|| {
		unclaimed.packet(pid);
		unclaimed.packet(pid);
	});
	assert_eq!(lines.len(), 1);
	assert_eq!(unclaimed.dropped().get(&pid), Some(&2));
}

/// An input arriving packet by packet, one chunk each.
struct Feed {
	demux: Demux,
	counters: HashMap<Pid, u8>,
	version: VersionNumber,
	start: Instant,
	/// Milliseconds since `start`.
	now: u64,
}

impl Feed {
	fn new() -> Self {
		let start = Instant::now();
		let mut demux = Demux::new(false);
		// The framer locks onto a packet that another follows.
		demux.push(&[NULL_PACKET; 2].concat(), start.into());
		while demux.next().unwrap().is_some() {}
		demux.drain();
		Self {
			demux,
			counters: HashMap::new(),
			version: VersionNumber::default(),
			start,
			now: 0,
		}
	}

	fn packet(&mut self, mut pkt: TsPacket) {
		let counter = self.counters.entry(Pid::of(&pkt)).or_default();
		pkt[3] = pkt[3] & 0xf0 | *counter;
		*counter = (*counter + 1) & 0x0f;
		let arrival = self.start + Duration::from_millis(self.now);
		self.demux.push(&pkt, arrival.into());
		assert!(self.demux.next().unwrap().is_some());
		self.demux.drain();
	}

	fn table(&mut self, on: Pid, section: &[u8]) {
		let mut packets = Vec::new();
		section_packets(&mut packets, on, section, false).unwrap();
		for pkt in packets.as_chunks().0 {
			self.packet(*pkt);
		}
	}

	/// A new PAT of program 1 alone, its PMT on `pmt_pid`.
	fn pat(&mut self, pmt_pid: Pid) {
		self.version.increment();
		let pat = Pat {
			transport_stream_id: 1,
			programs: vec![Association {
				program_number: 1,
				pmt_pid,
			}],
		};
		self.table(Pid::PAT, &encode_pat(&pat, self.version).unwrap());
	}
}

/// A PAT section with a bad CRC.
const BAD_PAT: [u8; 16] = [0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0, 0, 0, 0, 0];

fn bad_crc(errors: u64, suppressed: u64) -> String {
	format!("dropped a PSI section with a bad CRC errors={errors} suppressed={suppressed}")
}

/// Every damaged section is counted, but the PAT's and the PMTs' each warn once a minute, though a
/// sender moves the PMT to another PID each time.
#[test]
fn damaged_tables_warn_once_a_minute() {
	let pmt = Pmt {
		program_number: 1,
		pcr_pid: Some(pid(0x1ff)),
		program_info: Vec::new(),
		streams: Vec::new(),
	};
	let mut bad_pmt = encode_pmt(&pmt, VersionNumber::default()).unwrap().to_vec();
	*bad_pmt.last_mut().unwrap() ^= 1;
	let mut feed = Feed::new();
	let lines = warnings(|| {
		for round in 0..3 {
			feed.now = round * 59_999;
			for index in 0..100 {
				let on = pid(0x1000 + index);
				feed.pat(on);
				feed.table(on, &bad_pmt);
				if index == 0 {
					feed.table(Pid::PAT, &BAD_PAT);
				}
			}
		}
	});
	// The second round comes a millisecond short of the minute.
	assert_eq!(lines, [bad_crc(1, 0), bad_crc(1, 0), bad_crc(3, 199), bad_crc(3, 1)]);
	assert_eq!(feed.demux.crc_errors().values().sum::<u64>(), 303);
}

/// Sections damaged in the packet that warns count as left out of the next warning, all but the one
/// it logged.
#[test]
fn damaged_tables_of_one_packet_are_all_accounted_for() {
	let mut feed = Feed::new();
	// Three sections past the header and its pointer, then stuffing.
	let mut packet = [0xff; PACKET_SIZE];
	packet[..5].copy_from_slice(&[0x47, 0x40, 0, 0x10, 0]);
	packet[5..5 + 3 * BAD_PAT.len()].copy_from_slice(&BAD_PAT.repeat(3));
	let lines = warnings(|| {
		feed.packet(packet);
		feed.now = 60_000;
		feed.table(Pid::PAT, &BAD_PAT);
	});
	assert_eq!(lines, [bad_crc(3, 0), bad_crc(4, 2)]);
}
