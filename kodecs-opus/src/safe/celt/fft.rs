//! The mixed-radix FFT under the MDCT, ported from libopus 1.6.1's celt/kiss_fft.c.
//! Copyright (c) 2003-2004 Mark Borgerding, 2005-2007 Xiph.Org Foundation, and 2008 Gregory Maxwell.

use super::tables::FFT_TWIDDLES;

/// A complex sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::safe) struct Cpx {
	pub r: f32,
	pub i: f32,
}

impl Cpx {
	fn add(self, other: Self) -> Self {
		Self {
			r: self.r + other.r,
			i: self.i + other.i,
		}
	}

	fn sub(self, other: Self) -> Self {
		Self {
			r: self.r - other.r,
			i: self.i - other.i,
		}
	}

	fn mul(self, other: Self) -> Self {
		Self {
			r: self.r * other.r - self.i * other.i,
			i: self.r * other.i + self.i * other.r,
		}
	}
}

/// One FFT size's precomputed plan.
#[derive(Debug)]
pub(in crate::safe) struct FftState {
	pub nfft: usize,
	/// The forward transform's normalization, which the encoder's MDCT and tonality analysis apply.
	pub scale: f32,
	/// How many times this size halves the largest, whose twiddles every size shares; -1 for
	/// the largest itself.
	pub shift: i32,
	/// Pairs of radix and the remaining length after it.
	pub factors: [i16; 16],
	pub bitrev: &'static [i16],
}

const MAX_FACTORS: usize = 8;

fn twiddle(index: usize) -> Cpx {
	let [r, i] = FFT_TWIDDLES[index];
	Cpx { r, i }
}

/// libopus's `opus_fft`: the forward transform of `input` into `output`, scaled by
/// `1 / nfft`.
pub(in crate::safe) fn fft(state: &FftState, input: &[Cpx], output: &mut [Cpx]) {
	for (x, &rev) in input[..state.nfft].iter().zip(state.bitrev) {
		output[rev as usize] = Cpx {
			r: x.r * state.scale,
			i: x.i * state.scale,
		};
	}
	fft_impl(state, output);
}

/// Transform `data`, already in bit-reversed order, in place and unnormalized.
pub(super) fn fft_impl(state: &FftState, data: &mut [Cpx]) {
	let data = &mut data[..state.nfft];
	let shift = state.shift.max(0) as u32;
	let factor = |index: usize| state.factors[index] as usize;
	let mut fstride = [0usize; MAX_FACTORS];
	fstride[0] = 1;
	let mut stages = 0;
	loop {
		let radix = factor(2 * stages);
		let m = factor(2 * stages + 1);
		fstride[stages + 1] = fstride[stages] * radix;
		stages += 1;
		if m == 1 {
			break;
		}
	}
	let mut m = factor(2 * stages - 1);
	for stage in (0..stages).rev() {
		let m2 = if stage != 0 { factor(2 * stage - 1) } else { 1 };
		let n = fstride[stage];
		let stride = n << shift;
		match factor(2 * stage) {
			2 => bfly2(data, m, n),
			4 => bfly4(data, stride, m, n, m2),
			3 => bfly3(data, stride, m, n, m2),
			5 => bfly5(data, stride, m, n, m2),
			radix => unreachable!("the static FFT plans have no radix {radix}"),
		}
		m = m2;
	}
}

fn bfly2(data: &mut [Cpx], m: usize, n: usize) {
	// The radix-2 stage always follows a radix-4 one, so m is 4.
	assert_eq!(m, 4);
	// libopus spells it 0.7071067812f, the same f32.
	let tw = std::f32::consts::FRAC_1_SQRT_2;
	for base in (0..n).map(|block| block * 8) {
		let f = &mut data[base..base + 8];
		let t = f[4];
		f[4] = f[0].sub(t);
		f[0] = f[0].add(t);
		let t = Cpx {
			r: (f[5].r + f[5].i) * tw,
			i: (f[5].i - f[5].r) * tw,
		};
		f[5] = f[1].sub(t);
		f[1] = f[1].add(t);
		let t = Cpx { r: f[6].i, i: -f[6].r };
		f[6] = f[2].sub(t);
		f[2] = f[2].add(t);
		let t = Cpx {
			r: (f[7].i - f[7].r) * tw,
			i: -(f[7].i + f[7].r) * tw,
		};
		f[7] = f[3].sub(t);
		f[3] = f[3].add(t);
	}
}

fn bfly4(data: &mut [Cpx], fstride: usize, m: usize, n: usize, mm: usize) {
	if m == 1 {
		// Every twiddle is 1.
		for base in (0..n).map(|block| block * 4) {
			let f = &mut data[base..base + 4];
			let scratch0 = f[0].sub(f[2]);
			f[0] = f[0].add(f[2]);
			let scratch1 = f[1].add(f[3]);
			f[2] = f[0].sub(scratch1);
			f[0] = f[0].add(scratch1);
			let scratch1 = f[1].sub(f[3]);
			f[1] = Cpx {
				r: scratch0.r + scratch1.i,
				i: scratch0.i - scratch1.r,
			};
			f[3] = Cpx {
				r: scratch0.r - scratch1.i,
				i: scratch0.i + scratch1.r,
			};
		}
		return;
	}
	let (m2, m3) = (2 * m, 3 * m);
	for block in 0..n {
		let base = block * mm;
		let (mut tw1, mut tw2, mut tw3) = (0, 0, 0);
		for k in base..base + m {
			let scratch0 = data[k + m].mul(twiddle(tw1));
			let scratch1 = data[k + m2].mul(twiddle(tw2));
			let scratch2 = data[k + m3].mul(twiddle(tw3));
			let scratch5 = data[k].sub(scratch1);
			data[k] = data[k].add(scratch1);
			let scratch3 = scratch0.add(scratch2);
			let scratch4 = scratch0.sub(scratch2);
			data[k + m2] = data[k].sub(scratch3);
			tw1 += fstride;
			tw2 += fstride * 2;
			tw3 += fstride * 3;
			data[k] = data[k].add(scratch3);
			data[k + m] = Cpx {
				r: scratch5.r + scratch4.i,
				i: scratch5.i - scratch4.r,
			};
			data[k + m3] = Cpx {
				r: scratch5.r - scratch4.i,
				i: scratch5.i + scratch4.r,
			};
		}
	}
}

fn bfly3(data: &mut [Cpx], fstride: usize, m: usize, n: usize, mm: usize) {
	let m2 = 2 * m;
	let epi3 = twiddle(fstride * m);
	for block in 0..n {
		let base = block * mm;
		let (mut tw1, mut tw2) = (0, 0);
		for k in base..base + m {
			let scratch1 = data[k + m].mul(twiddle(tw1));
			let scratch2 = data[k + m2].mul(twiddle(tw2));
			let scratch3 = scratch1.add(scratch2);
			let mut scratch0 = scratch1.sub(scratch2);
			tw1 += fstride;
			tw2 += fstride * 2;
			data[k + m] = Cpx {
				r: data[k].r - scratch3.r * 0.5,
				i: data[k].i - scratch3.i * 0.5,
			};
			scratch0.r *= epi3.i;
			scratch0.i *= epi3.i;
			data[k] = data[k].add(scratch3);
			data[k + m2] = Cpx {
				r: data[k + m].r + scratch0.i,
				i: data[k + m].i - scratch0.r,
			};
			data[k + m] = Cpx {
				r: data[k + m].r - scratch0.i,
				i: data[k + m].i + scratch0.r,
			};
		}
	}
}

fn bfly5(data: &mut [Cpx], fstride: usize, m: usize, n: usize, mm: usize) {
	let ya = twiddle(fstride * m);
	let yb = twiddle(fstride * 2 * m);
	for block in 0..n {
		let base = block * mm;
		for u in 0..m {
			let (k0, k1, k2, k3, k4) = (
				base + u,
				base + m + u,
				base + 2 * m + u,
				base + 3 * m + u,
				base + 4 * m + u,
			);
			let scratch0 = data[k0];
			let scratch1 = data[k1].mul(twiddle(u * fstride));
			let scratch2 = data[k2].mul(twiddle(2 * u * fstride));
			let scratch3 = data[k3].mul(twiddle(3 * u * fstride));
			let scratch4 = data[k4].mul(twiddle(4 * u * fstride));
			let scratch7 = scratch1.add(scratch4);
			let scratch10 = scratch1.sub(scratch4);
			let scratch8 = scratch2.add(scratch3);
			let scratch9 = scratch2.sub(scratch3);
			data[k0] = Cpx {
				r: data[k0].r + (scratch7.r + scratch8.r),
				i: data[k0].i + (scratch7.i + scratch8.i),
			};
			let scratch5 = Cpx {
				r: scratch0.r + (scratch7.r * ya.r + scratch8.r * yb.r),
				i: scratch0.i + (scratch7.i * ya.r + scratch8.i * yb.r),
			};
			let scratch6 = Cpx {
				r: scratch10.i * ya.i + scratch9.i * yb.i,
				i: -(scratch10.r * ya.i + scratch9.r * yb.i),
			};
			data[k1] = scratch5.sub(scratch6);
			data[k4] = scratch5.add(scratch6);
			let scratch11 = Cpx {
				r: scratch0.r + (scratch7.r * yb.r + scratch8.r * ya.r),
				i: scratch0.i + (scratch7.i * yb.r + scratch8.i * ya.r),
			};
			let scratch12 = Cpx {
				r: scratch9.i * ya.i - scratch10.i * yb.i,
				i: scratch10.r * yb.i - scratch9.r * ya.i,
			};
			data[k2] = scratch11.add(scratch12);
			data[k3] = scratch11.sub(scratch12);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::super::tables::FFT_STATES;
	use super::*;

	#[test]
	fn matches_a_naive_dft_at_every_size() {
		for state in &FFT_STATES {
			let n = state.nfft;
			let input: Vec<Cpx> = (0..n)
				.map(|k| {
					let k = k as f32;
					Cpx {
						r: (0.37 * k).sin() + if k == 3.0 { 1.0 } else { 0.0 },
						i: (0.11 * k * k).cos() * 0.5,
					}
				})
				.collect();
			let mut data = [Cpx::default(); 480];
			for (k, &sample) in input.iter().enumerate() {
				data[state.bitrev[k] as usize] = sample;
			}
			fft_impl(state, &mut data);

			let mut max_error = 0.0f64;
			let mut max_magnitude = 0.0f64;
			for (k, out) in data[..n].iter().enumerate() {
				let (mut re, mut im) = (0.0f64, 0.0f64);
				for (j, x) in input.iter().enumerate() {
					let phase = -2.0 * std::f64::consts::PI * ((j * k) % n) as f64 / n as f64;
					re += f64::from(x.r) * phase.cos() - f64::from(x.i) * phase.sin();
					im += f64::from(x.r) * phase.sin() + f64::from(x.i) * phase.cos();
				}
				max_magnitude = max_magnitude.max(re.hypot(im));
				max_error = max_error.max((f64::from(out.r) - re).hypot(f64::from(out.i) - im));
			}
			assert!(
				max_error < 1e-4 * max_magnitude,
				"{n}-point FFT: error {max_error} against magnitude {max_magnitude}"
			);
		}
	}
}
