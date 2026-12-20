//! Scalar soft clipping from libopus 1.6.1's src/opus.c.
//! Copyright (c) 2011 Xiph.Org Foundation and 2024 Arm Limited.

/// Soft clip interleaved PCM, carrying the last curve across the packet boundary.
pub(super) fn apply(pcm: &mut [f32], memory: &mut [f32]) {
	let channels = memory.len();
	let samples = pcm.len() / channels;
	for sample in &mut *pcm {
		*sample = sample.clamp(-2.0, 2.0);
	}
	for (channel, memory) in memory.iter_mut().enumerate() {
		let mut curve = *memory;
		for frame in pcm.chunks_exact_mut(channels) {
			let x = &mut frame[channel];
			if *x * curve >= 0.0 {
				break;
			}
			*x += curve * *x * *x;
		}

		let first = pcm[channel];
		let sample = |i: usize| i * channels + channel;
		let mut cursor = 0;
		while cursor < samples {
			let Some(index) = (cursor..samples).find(|&i| pcm[sample(i)].abs() > 1.0) else {
				curve = 0.0;
				break;
			};
			let peak_sign = pcm[sample(index)];
			let mut start = index;
			while start > 0 && peak_sign * pcm[sample(start - 1)] >= 0.0 {
				start -= 1;
			}
			let mut end = index;
			let mut peak = index;
			let mut max = peak_sign.abs();
			while end < samples && peak_sign * pcm[sample(end)] >= 0.0 {
				let value = pcm[sample(end)].abs();
				if value > max {
					max = value;
					peak = end;
				}
				end += 1;
			}
			let crosses_boundary = start == 0 && peak_sign * pcm[channel] >= 0.0;

			curve = (max - 1.0) / (max * max);
			// Bias the peak just below full scale, as the reference does.
			curve += curve * 2.4e-7;
			if peak_sign > 0.0 {
				curve = -curve;
			}
			for i in start..end {
				let x = &mut pcm[sample(i)];
				*x += curve * *x * *x;
			}
			if crosses_boundary && peak >= 2 {
				let mut offset = first - pcm[channel];
				let delta = offset / peak as f32;
				for i in cursor..peak {
					offset -= delta;
					let x = &mut pcm[sample(i)];
					*x = (*x + offset).clamp(-1.0, 1.0);
				}
			}
			cursor = end;
		}
		*memory = curve;
	}
}

#[cfg(test)]
mod tests {
	use super::apply;

	#[test]
	fn carries_clipping_until_each_channels_zero_crossing() {
		let mut memory = [0.0; 2];
		let mut packet = [0.5, -0.5, 1.5, -1.0, 2.1, -1.5];
		apply(&mut packet, &mut memory);
		assert!(packet.iter().all(|x| x.abs() <= 1.0));
		assert!(memory[0] < 0.0 && memory[1] > 0.0);

		let mut next = [0.5, -0.5, -0.5, 0.5];
		apply(&mut next, &mut memory);
		assert_eq!(
			next,
			[
				0.5 + (-0.25 - 0.25 * 2.4e-7) * 0.25,
				-0.5 + (2.0 / 9.0) * (1.0 + 2.4e-7) * 0.25,
				-0.5,
				0.5
			]
		);
		assert_eq!(memory, [0.0; 2]);
	}
}
