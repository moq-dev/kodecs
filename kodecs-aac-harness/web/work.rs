//! A frame at 48 kHz, from the same bit writer as the replay tests.
//! The stage benchmarks deliberately exclude the final synthesis bank.
use kodecs_aac::Decoder;
use kodecs_aac::internals::{self as api, High, Matrix, QmfScratch, SbrFrame, Stereo};
use std::hint::black_box;

#[path = "../../kodecs-aac/tests/data/he.rs"]
mod he;

/// One encode iteration already covers 48 frames.
pub fn iterations(stage: &str) -> usize {
	if stage.starts_with("enc") { 32 } else { 1024 }
}

pub struct Work {
	unit: Vec<u8>,
	decoder: Decoder,
	config: api::Config,
	samples: [f32; 4096],
	payload: Vec<u8>,
	frame: SbrFrame,
	high: Box<High>,
	stereo: Box<Stereo>,
	scratch: Box<QmfScratch>,
	mono: Box<Matrix>,
	left: Box<Matrix>,
	right: Box<Matrix>,
}

impl Work {
	pub fn new(mode: usize) -> Self {
		let asc = if mode == 0 { &[0x13, 0x10] } else { &[0x13, 0x08] };
		let mut decoder = Decoder::new(asc).unwrap();
		let unit = he::access_unit(mode);
		let mut samples = [0.0; 4096];
		assert_eq!(decoder.decode_interleaved(&unit, &mut samples), Ok(2048));
		assert!(samples.as_chunks::<2>().0.iter().any(|s| s[0] != s[1]));
		let mut work = Self {
			decoder,
			config: api::parse_config(asc).unwrap(),
			unit,
			samples,
			payload: he::payload(mode),
			frame: SbrFrame::new(),
			high: Box::new(High::new()),
			stereo: Box::new(Stereo::new()),
			scratch: Box::new(QmfScratch::new()),
			mono: Box::new(Matrix::new()),
			left: Box::new(Matrix::new()),
			right: Box::new(Matrix::new()),
		};
		work.sbr();
		work
	}

	pub fn decode(&mut self) -> f32 {
		let n = self.decoder.decode_interleaved(&self.unit, &mut self.samples).unwrap();
		assert_eq!(n, 2048);
		black_box(&self.samples)[2048]
	}

	pub fn sbr(&mut self) {
		let config = self.config;
		let span = ((self.payload.len() as u32) << 16) | (u32::from(config.layout.front == 2) << 25);
		api::side_info(&self.payload, span, config, &mut self.frame).unwrap();
		api::reconstruct(
			&self.frame,
			false,
			&self.samples[..1024],
			&mut self.high,
			&mut self.mono,
			&mut self.scratch,
		)
		.unwrap();
		black_box(&self.mono);
	}

	pub fn ps(&mut self) {
		*self.left = *self.mono;
		assert!(api::stereo_bands(&self.frame, &mut self.stereo, &mut self.left, &mut self.right).unwrap());
		black_box((&self.left, &self.right));
	}
}
