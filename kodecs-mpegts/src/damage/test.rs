use super::*;
use std::sync::{Arc, Mutex};
use tracing::{Event, Metadata, Subscriber, field::Field, span};

#[derive(Default)]
struct Warnings(Mutex<Vec<String>>);

impl Subscriber for Warnings {
	fn enabled(&self, metadata: &Metadata<'_>) -> bool {
		*metadata.level() == tracing::Level::WARN
	}

	fn event(&self, event: &Event<'_>) {
		let mut message = String::new();
		let mut count = String::new();
		event.record(&mut |field: &Field, value: &dyn std::fmt::Debug| match field.name() {
			"message" => message = format!("{value:?}"),
			"count" => count = format!("{value:?}"),
			_ => {}
		});
		self.0.lock().unwrap().push(format!("{message} count={count}"));
	}

	fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
		span::Id::from_u64(1)
	}
	fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
	fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
	fn enter(&self, _: &span::Id) {}
	fn exit(&self, _: &span::Id) {}
}

fn warnings(run: impl FnOnce()) -> Vec<String> {
	let warnings = Arc::new(Warnings::default());
	tracing::subscriber::with_default(warnings.clone(), run);
	std::mem::take(&mut *warnings.0.lock().unwrap())
}

#[test]
fn a_quiet_pid_starts_a_new_burst_between_summary_ticks() {
	let lines = warnings(|| {
		let mut now = Instant::now();
		let mut log = Log::default();
		let error = super::super::Error::Malformed("broken PES".into());
		log.record(Pid(97), &error, now);
		now += INTERVAL / 2;
		log.record(Pid(97), &error, now);
		now += INTERVAL / 2;
		log.flush(now);
		// This PID is quiet for a full interval before the next global summary tick.
		now += INTERVAL / 2;
		log.record(Pid(97), &error, now);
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
		let error = super::super::Error::Malformed("broken PES".into());
		log.record(Pid(97), &error, now);
		for _ in 0..4 {
			now += INTERVAL / 2;
			log.record(Pid(97), &error, now);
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
