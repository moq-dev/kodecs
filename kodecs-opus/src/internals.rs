//! The codec's kernels by name, for this repository's benchmarks: a [`Workload`] per
//! [`Kernel`]. Behind the `internals` feature, which no semver promise covers.

use std::fmt;

use crate::safe::{celt_internals as celt, encoder_internals as encoder, silk_internals as silk};

/// A kernel with the input it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kernel {
	/// CELT's forward MDCT of a 20 ms frame.
	MdctForward,
	/// CELT's inverse MDCT of a 20 ms frame, with its overlap-add.
	MdctBackward,
	/// The complex FFT inside that MDCT.
	Fft,
	/// CELT's pitch prefilter comb over a 20 ms frame, cross-fading two periods.
	CombFilter,
	/// CELT's coarse pitch correlation on a 20 ms frame.
	PitchXcorr,
	/// CELT's PVQ search of bands from 4 to 176 bins.
	PvqSearch,
	/// SILK's delayed-decision noise shaping quantizer on a 20 ms wideband frame.
	NsqDelDec,
	/// SILK's encoder resampler from 48 to 16 kHz over a 20 ms frame.
	Resampler,
	/// One gate's product in the tonality analysis's GRU.
	GemmAccum,
}

impl Kernel {
	/// Every kernel.
	pub const ALL: [Self; 9] = [
		Self::MdctForward,
		Self::MdctBackward,
		Self::Fft,
		Self::CombFilter,
		Self::PitchXcorr,
		Self::PvqSearch,
		Self::NsqDelDec,
		Self::GemmAccum,
		Self::Resampler,
	];

	/// What a call processes: output coefficients or samples, input samples for the
	/// resampler, lags for the correlation, bins for the PVQ search, and multiply-adds for the
	/// product.
	pub fn items(self) -> u64 {
		let items = match self {
			Self::MdctForward | Self::MdctBackward => celt::MDCT,
			Self::Fft => celt::FFT,
			Self::CombFilter => celt::COMB,
			Self::PitchXcorr => celt::XCORR.1,
			Self::PvqSearch => celt::PVQ.iter().map(|&(n, _)| n).sum(),
			Self::NsqDelDec => silk::NSQ,
			Self::Resampler => silk::RESAMPLE,
			Self::GemmAccum => encoder::GEMM,
		};
		items as u64
	}
}

impl fmt::Display for Kernel {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let name = match self {
			Self::MdctForward => "mdct/forward",
			Self::MdctBackward => "mdct/backward",
			Self::Fft => "fft",
			Self::CombFilter => "comb_filter",
			Self::PitchXcorr => "pitch_xcorr",
			Self::PvqSearch => "pvq_search",
			Self::NsqDelDec => "nsq_del_dec",
			Self::Resampler => "resampler",
			Self::GemmAccum => "gemm_accum",
		};
		f.write_str(name)
	}
}

/// A kernel's input, built once, and its output, which each [`run`](Self::run) overwrites.
pub struct Workload(Box<dyn FnMut() -> u64>);

impl Workload {
	/// `kernel`'s input.
	pub fn new(kernel: Kernel) -> Self {
		Self(match kernel {
			Kernel::MdctForward => celt::mdct_forward(),
			Kernel::MdctBackward => celt::mdct_backward(),
			Kernel::Fft => celt::fft_forward(),
			Kernel::CombFilter => celt::comb(),
			Kernel::PitchXcorr => celt::xcorr(),
			Kernel::PvqSearch => celt::pvq(),
			Kernel::NsqDelDec => silk::nsq_del_dec(),
			Kernel::Resampler => silk::resample(),
			Kernel::GemmAccum => encoder::gemm(),
		})
	}

	/// Run the kernel once, returning a value that depends on its output.
	pub fn run(&mut self) -> u64 {
		(self.0)()
	}
}

impl fmt::Debug for Workload {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Workload").finish_non_exhaustive()
	}
}
