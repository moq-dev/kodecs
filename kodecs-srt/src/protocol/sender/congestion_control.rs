use std::time::Duration;

use crate::Instant;

use crate::options::{ByteCount, DataRate, PacketCount, PacketRate};

#[derive(Debug, Default)]
pub(super) struct RateEstimate {
	pub mean: u64,
}

#[derive(Debug, Default)]
pub(super) struct RateEstimation {
	total: i128,
	last: i128,
	mean: i128,
	variance: i128,
}

impl RateEstimation {
	pub(super) fn increment(&mut self, count: u64) {
		self.total += count as i128;
	}

	pub(super) fn calculate(&mut self, time: Duration) -> RateEstimate {
		let count = self.total - self.last;
		let time = time.as_micros() as i128;
		if time > 0 {
			let rate = count * 1_000_000 / time;
			if self.mean == 0 && self.variance == 0 {
				self.mean = rate;
			} else {
				// favor speeding up over slowing down
				self.mean = if rate > self.mean {
					(self.mean + rate) / 2
				} else {
					(self.mean * 7 + rate) / 8
				};
				let diff = (self.mean - rate).abs();
				self.variance = (self.variance * 3 + diff) / 4;
			}
			self.last = self.total;
		}
		RateEstimate { mean: self.mean as u64 }
	}
}

#[derive(Debug, Default)]
pub(super) struct InputRateEstimate {
	pub packets: RateEstimate,
	pub bytes: RateEstimate,
}

#[derive(Debug, Default)]
pub(super) struct InputRateEstimation {
	pub packets: RateEstimation,
	pub bytes: RateEstimation,
}

impl InputRateEstimation {
	fn add(&mut self, (packets, bytes): (PacketCount, ByteCount)) {
		self.packets.increment(packets.into());
		self.bytes.increment(bytes.into());
	}

	pub(super) fn calculate(&mut self, elapsed: Duration) -> InputRateEstimate {
		InputRateEstimate {
			packets: self.packets.calculate(elapsed),
			bytes: self.bytes.calculate(elapsed),
		}
	}
}

/// Paces the sender at libsrt's default ceiling, one gigabit per second.
#[derive(Debug, Default)]
pub(super) struct SenderCongestionControl {
	next: Option<Instant>,
	estimation: InputRateEstimation,
}

// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-5.1.2
impl SenderCongestionControl {
	const GIGABIT: DataRate = DataRate(1_000_000_000 / 8);

	pub(super) fn on_input(&mut self, now: Instant, packets: PacketCount, bytes: ByteCount) -> Option<Duration> {
		const PERIOD: Duration = Duration::from_millis(100);
		let result = match self.next.as_mut() {
			None => {
				self.next = Some(now.saturating_add(PERIOD));
				None
			}
			Some(next) if now < *next => None,
			Some(next) => {
				let overflow = now - *next;
				let overflow_periods = overflow.as_millis() / PERIOD.as_millis();
				let elapsed_periods = 1 + overflow_periods as u32;
				let elapsed = PERIOD.saturating_mul(elapsed_periods);
				*next = next.saturating_add(elapsed);

				let estimate = self.estimation.calculate(elapsed);
				let data_rate = estimate.bytes.mean;
				let packet_rate = estimate.packets.mean;

				Some(Self::calculate_snd_period(PacketRate(packet_rate), DataRate(data_rate)))
			}
		};

		self.estimation.add((packets, bytes));

		result
	}

	// from https://github.com/Haivision/srt/blob/580d8992c20ba4ff48d58b29fddf5fd5e7037f9d/srtcore/congctl.cpp#L166-L166
	fn calculate_snd_period(packet_rate: PacketRate, data_rate: DataRate) -> Duration {
		if packet_rate > PacketRate(0)
			&& let Some(period) = Self::GIGABIT.period(data_rate / packet_rate)
		{
			return period;
		}
		Duration::from_micros(1)
	}
}

#[cfg(test)]
mod test;
