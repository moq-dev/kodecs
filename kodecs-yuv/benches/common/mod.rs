//! Shared helpers for kodecs-yuv benchmark targets.
#![allow(dead_code, reason = "shared benchmark helpers used across separate bench binaries")]

use std::fmt;

use kodecs_yuv::{
	Color, Filter, I420, Matrix, Nv12, Packed, PackedScaler, Plane, Range, Size, Yuv, YuvScaler, Yuyv, from_rgb,
	i420_to_nv12, nv12_to_i420, to_rgb, yuyv_to_i420, yuyv_to_nv12,
};

pub const HD: Size = Size {
	width: 1280,
	height: 720,
};
pub const FHD: Size = Size {
	width: 1920,
	height: 1080,
};
pub const UHD: Size = Size {
	width: 3840,
	height: 2160,
};
pub const COLOR: Color = Color {
	matrix: Matrix::Bt709,
	range: Range::Limited,
};

pub fn pattern(len: usize, seed: u32) -> Vec<u8> {
	let tile = len.min(16_381);
	let mut out = vec![0u8; len];
	for (i, byte) in out[..tile].iter_mut().enumerate() {
		*byte = ((i as u32).wrapping_add(seed).wrapping_mul(2_654_435_761) >> 24) as u8;
	}
	let mut filled = tile;
	while filled < len {
		let step = filled.min(len - filled);
		out.copy_within(..step, filled);
		filled += step;
	}
	out
}

pub fn nv12_bytes(s: Size) -> u64 {
	(s.width * s.height * 3 / 2) as u64
}

pub fn nv12_scale_bytes(input: Size, output: Size) -> u64 {
	nv12_bytes(input) + nv12_bytes(output)
}

pub fn nv12<B>(y: B, uv: B, width: usize) -> Yuv<B> {
	Yuv::Nv12(Nv12 {
		y: Plane { data: y, stride: width },
		uv: Plane {
			data: uv,
			stride: width,
		},
	})
}

pub struct Input {
	pub scaler: YuvScaler,
	pub src: Vec<u8>,
	pub dst: Vec<u8>,
	pub widths: (usize, usize),
	pub luma: (usize, usize),
}

pub fn setup_nv12(input: Size, output: Size, filter: Filter) -> Input {
	let luma = (input.width * input.height, output.width * output.height);
	Input {
		scaler: YuvScaler::new(input, output, filter).unwrap(),
		src: pattern(luma.0 * 3 / 2, 0),
		dst: vec![0; luma.1 * 3 / 2],
		widths: (input.width, output.width),
		luma,
	}
}

pub fn run_nv12(input: &mut Input) -> u8 {
	let (y, uv) = input.src.split_at(input.luma.0);
	let (to_y, to_uv) = input.dst.split_at_mut(input.luma.1);
	let (from, to) = input.widths;
	let src = Nv12 {
		y: Plane { data: y, stride: from },
		uv: Plane { data: uv, stride: from },
	};
	let dst = Nv12 {
		y: Plane { data: to_y, stride: to },
		uv: Plane {
			data: to_uv,
			stride: to,
		},
	};
	input.scaler.scale_nv12(src, dst).unwrap();
	input.dst[0]
}

#[derive(Clone, Copy)]
pub enum ScaleKind {
	Nv12,
	I420,
	Rgba,
	Rgb24,
}

#[derive(Clone, Copy)]
pub struct ScaleCase(pub &'static str, pub Size, pub Size, pub ScaleKind, pub Filter);

impl fmt::Display for ScaleCase {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", self.0)
	}
}

impl ScaleCase {
	pub fn bytes(self) -> u64 {
		let pixels = (self.1.width * self.1.height + self.2.width * self.2.height) as u64;
		match self.3 {
			ScaleKind::Nv12 | ScaleKind::I420 => pixels * 3 / 2,
			ScaleKind::Rgba => pixels * 4,
			ScaleKind::Rgb24 => pixels * 3,
		}
	}
}

pub enum ScaleState {
	Yuv {
		scaler: YuvScaler,
		kind: ScaleKind,
		src: Vec<u8>,
		dst: Vec<u8>,
		from: Size,
		to: Size,
	},
	Packed {
		scaler: PackedScaler,
		layout: Packed,
		channels: usize,
		src: Vec<u8>,
		dst: Vec<u8>,
		from: Size,
		to: Size,
	},
}

pub fn setup_scale_case(ScaleCase(_, from, to, kind, filter): ScaleCase) -> ScaleState {
	match kind {
		ScaleKind::Nv12 | ScaleKind::I420 => ScaleState::Yuv {
			scaler: YuvScaler::new(from, to, filter).unwrap(),
			kind,
			src: pattern(from.width * from.height * 3 / 2, 11),
			dst: vec![0; to.width * to.height * 3 / 2],
			from,
			to,
		},
		ScaleKind::Rgba | ScaleKind::Rgb24 => {
			let (layout, channels) = if matches!(kind, ScaleKind::Rgba) {
				(Packed::Rgba, 4)
			} else {
				(Packed::Rgb, 3)
			};
			ScaleState::Packed {
				scaler: PackedScaler::new(from, to, filter).unwrap(),
				layout,
				channels,
				src: pattern(from.width * from.height * channels, 23),
				dst: vec![0; to.width * to.height * channels],
				from,
				to,
			}
		}
	}
}

pub fn run_scale_case(state: &mut ScaleState) -> u8 {
	match state {
		ScaleState::Yuv {
			scaler,
			kind: ScaleKind::Nv12,
			src,
			dst,
			from,
			to,
		} => {
			let (y, uv) = src.split_at(from.width * from.height);
			let (to_y, to_uv) = dst.split_at_mut(to.width * to.height);
			scaler
				.scale_nv12(
					Nv12 {
						y: Plane {
							data: y,
							stride: from.width,
						},
						uv: Plane {
							data: uv,
							stride: from.width,
						},
					},
					Nv12 {
						y: Plane {
							data: to_y,
							stride: to.width,
						},
						uv: Plane {
							data: to_uv,
							stride: to.width,
						},
					},
				)
				.unwrap();
			dst[0]
		}
		ScaleState::Yuv {
			scaler,
			kind: ScaleKind::I420,
			src,
			dst,
			from,
			to,
		} => {
			let fl = from.width * from.height;
			let fc = fl / 4;
			let (y, rest) = src.split_at(fl);
			let (cb, cr) = rest.split_at(fc);
			let tl = to.width * to.height;
			let tc = tl / 4;
			let (to_y, to_rest) = dst.split_at_mut(tl);
			let (to_cb, to_cr) = to_rest.split_at_mut(tc);
			scaler
				.scale_i420(
					I420 {
						y: Plane {
							data: y,
							stride: from.width,
						},
						cb: Plane {
							data: cb,
							stride: from.width / 2,
						},
						cr: Plane {
							data: cr,
							stride: from.width / 2,
						},
					},
					I420 {
						y: Plane {
							data: to_y,
							stride: to.width,
						},
						cb: Plane {
							data: to_cb,
							stride: to.width / 2,
						},
						cr: Plane {
							data: to_cr,
							stride: to.width / 2,
						},
					},
				)
				.unwrap();
			dst[0]
		}
		ScaleState::Yuv { .. } => unreachable!(),
		ScaleState::Packed {
			scaler,
			layout,
			channels,
			src,
			dst,
			from,
			to,
		} => {
			scaler
				.scale(
					Plane {
						data: src,
						stride: from.width * *channels,
					},
					Plane {
						data: dst,
						stride: to.width * *channels,
					},
					*layout,
				)
				.unwrap();
			dst[0]
		}
	}
}

#[derive(Clone, Copy)]
pub enum ConvertOp {
	RgbaToNv12,
	Nv12ToRgba,
	RgbaToI420,
	I420ToRgba,
	Rgb24ToNv12,
	Nv12ToRgb24,
	RgbaToYuyv,
	YuyvToRgba,
	YuyvToNv12,
	YuyvToI420,
	I420ToNv12,
	Nv12ToI420,
}

pub const ALL_CONVERT_OPS: [ConvertOp; 12] = [
	ConvertOp::RgbaToNv12,
	ConvertOp::Nv12ToRgba,
	ConvertOp::RgbaToI420,
	ConvertOp::I420ToRgba,
	ConvertOp::Rgb24ToNv12,
	ConvertOp::Nv12ToRgb24,
	ConvertOp::RgbaToYuyv,
	ConvertOp::YuyvToRgba,
	ConvertOp::YuyvToNv12,
	ConvertOp::YuyvToI420,
	ConvertOp::I420ToNv12,
	ConvertOp::Nv12ToI420,
];

#[derive(Clone, Copy)]
pub struct ConvertCase(pub &'static str, pub Size, pub ConvertOp);

impl fmt::Display for ConvertCase {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let op = match self.2 {
			ConvertOp::RgbaToNv12 => "rgba-to-nv12",
			ConvertOp::Nv12ToRgba => "nv12-to-rgba",
			ConvertOp::RgbaToI420 => "rgba-to-i420",
			ConvertOp::I420ToRgba => "i420-to-rgba",
			ConvertOp::Rgb24ToNv12 => "rgb24-to-nv12",
			ConvertOp::Nv12ToRgb24 => "nv12-to-rgb24",
			ConvertOp::RgbaToYuyv => "rgba-to-yuyv",
			ConvertOp::YuyvToRgba => "yuyv-to-rgba",
			ConvertOp::YuyvToNv12 => "yuyv-to-nv12",
			ConvertOp::YuyvToI420 => "yuyv-to-i420",
			ConvertOp::I420ToNv12 => "i420-to-nv12",
			ConvertOp::Nv12ToI420 => "nv12-to-i420",
		};
		write!(f, "{}-{op}", self.0)
	}
}

impl ConvertCase {
	pub fn bytes(self) -> u64 {
		let p = (self.1.width * self.1.height) as u64;
		match self.2 {
			ConvertOp::RgbaToNv12 | ConvertOp::Nv12ToRgba | ConvertOp::RgbaToI420 | ConvertOp::I420ToRgba => p * 11 / 2,
			ConvertOp::Rgb24ToNv12 | ConvertOp::Nv12ToRgb24 => p * 9 / 2,
			ConvertOp::RgbaToYuyv | ConvertOp::YuyvToRgba => p * 6,
			ConvertOp::YuyvToNv12 | ConvertOp::YuyvToI420 => p * 7 / 2,
			ConvertOp::I420ToNv12 | ConvertOp::Nv12ToI420 => p * 3,
		}
	}
}

pub struct ConvertState {
	size: Size,
	op: ConvertOp,
	src: Vec<u8>,
	dst: Vec<u8>,
}

pub fn setup_convert(ConvertCase(_, s, op): ConvertCase) -> ConvertState {
	let p = s.width * s.height;
	let (src_len, dst_len) = match op {
		ConvertOp::RgbaToNv12 | ConvertOp::RgbaToI420 => (4 * p, p * 3 / 2),
		ConvertOp::Nv12ToRgba | ConvertOp::I420ToRgba => (p * 3 / 2, 4 * p),
		ConvertOp::Rgb24ToNv12 => (3 * p, p * 3 / 2),
		ConvertOp::Nv12ToRgb24 => (p * 3 / 2, 3 * p),
		ConvertOp::RgbaToYuyv => (4 * p, 2 * p),
		ConvertOp::YuyvToRgba => (2 * p, 4 * p),
		ConvertOp::YuyvToNv12 | ConvertOp::YuyvToI420 => (2 * p, p * 3 / 2),
		ConvertOp::I420ToNv12 | ConvertOp::Nv12ToI420 => (p * 3 / 2, p * 3 / 2),
	};
	ConvertState {
		size: s,
		op,
		src: pattern(src_len, 41),
		dst: vec![0; dst_len],
	}
}

pub fn run_convert(state: &mut ConvertState) -> u8 {
	let s = state.size;
	let p = s.width * s.height;
	let c = p / 4;
	match state.op {
		ConvertOp::RgbaToNv12 => {
			let (y, uv) = state.dst.split_at_mut(p);
			from_rgb(
				s,
				Plane {
					data: &state.src,
					stride: 4 * s.width,
				},
				Packed::Rgba,
				nv12(y, uv, s.width),
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::Nv12ToRgba => {
			let (y, uv) = state.src.split_at(p);
			to_rgb(
				s,
				nv12(y, uv, s.width),
				Plane {
					data: &mut state.dst,
					stride: 4 * s.width,
				},
				Packed::Rgba,
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::RgbaToI420 => {
			let (y, rest) = state.dst.split_at_mut(p);
			let (cb, cr) = rest.split_at_mut(c);
			from_rgb(
				s,
				Plane {
					data: &state.src,
					stride: 4 * s.width,
				},
				Packed::Rgba,
				Yuv::I420(I420 {
					y: Plane {
						data: y,
						stride: s.width,
					},
					cb: Plane {
						data: cb,
						stride: s.width / 2,
					},
					cr: Plane {
						data: cr,
						stride: s.width / 2,
					},
				}),
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::I420ToRgba => {
			let (y, rest) = state.src.split_at(p);
			let (cb, cr) = rest.split_at(c);
			to_rgb(
				s,
				Yuv::I420(I420 {
					y: Plane {
						data: y,
						stride: s.width,
					},
					cb: Plane {
						data: cb,
						stride: s.width / 2,
					},
					cr: Plane {
						data: cr,
						stride: s.width / 2,
					},
				}),
				Plane {
					data: &mut state.dst,
					stride: 4 * s.width,
				},
				Packed::Rgba,
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::Rgb24ToNv12 => {
			let (y, uv) = state.dst.split_at_mut(p);
			from_rgb(
				s,
				Plane {
					data: &state.src,
					stride: 3 * s.width,
				},
				Packed::Rgb,
				nv12(y, uv, s.width),
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::Nv12ToRgb24 => {
			let (y, uv) = state.src.split_at(p);
			to_rgb(
				s,
				nv12(y, uv, s.width),
				Plane {
					data: &mut state.dst,
					stride: 3 * s.width,
				},
				Packed::Rgb,
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::RgbaToYuyv => {
			from_rgb(
				s,
				Plane {
					data: &state.src,
					stride: 4 * s.width,
				},
				Packed::Rgba,
				Yuv::Yuyv(Yuyv {
					plane: Plane {
						data: &mut state.dst,
						stride: 2 * s.width,
					},
				}),
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::YuyvToRgba => {
			to_rgb(
				s,
				Yuv::Yuyv(Yuyv {
					plane: Plane {
						data: &state.src,
						stride: 2 * s.width,
					},
				}),
				Plane {
					data: &mut state.dst,
					stride: 4 * s.width,
				},
				Packed::Rgba,
				COLOR,
			)
			.unwrap();
		}
		ConvertOp::YuyvToNv12 => {
			let (y, uv) = state.dst.split_at_mut(p);
			yuyv_to_nv12(
				s,
				Yuyv {
					plane: Plane {
						data: &state.src,
						stride: 2 * s.width,
					},
				},
				Nv12 {
					y: Plane {
						data: y,
						stride: s.width,
					},
					uv: Plane {
						data: uv,
						stride: s.width,
					},
				},
			)
			.unwrap();
		}
		ConvertOp::YuyvToI420 => {
			let (y, rest) = state.dst.split_at_mut(p);
			let (cb, cr) = rest.split_at_mut(c);
			yuyv_to_i420(
				s,
				Yuyv {
					plane: Plane {
						data: &state.src,
						stride: 2 * s.width,
					},
				},
				I420 {
					y: Plane {
						data: y,
						stride: s.width,
					},
					cb: Plane {
						data: cb,
						stride: s.width / 2,
					},
					cr: Plane {
						data: cr,
						stride: s.width / 2,
					},
				},
			)
			.unwrap();
		}
		ConvertOp::I420ToNv12 => {
			let (y, rest) = state.src.split_at(p);
			let (cb, cr) = rest.split_at(c);
			let (to_y, to_uv) = state.dst.split_at_mut(p);
			i420_to_nv12(
				s,
				I420 {
					y: Plane {
						data: y,
						stride: s.width,
					},
					cb: Plane {
						data: cb,
						stride: s.width / 2,
					},
					cr: Plane {
						data: cr,
						stride: s.width / 2,
					},
				},
				Nv12 {
					y: Plane {
						data: to_y,
						stride: s.width,
					},
					uv: Plane {
						data: to_uv,
						stride: s.width,
					},
				},
			)
			.unwrap();
		}
		ConvertOp::Nv12ToI420 => {
			let (y, uv) = state.src.split_at(p);
			let (to_y, to_rest) = state.dst.split_at_mut(p);
			let (to_cb, to_cr) = to_rest.split_at_mut(c);
			nv12_to_i420(
				s,
				Nv12 {
					y: Plane {
						data: y,
						stride: s.width,
					},
					uv: Plane {
						data: uv,
						stride: s.width,
					},
				},
				I420 {
					y: Plane {
						data: to_y,
						stride: s.width,
					},
					cb: Plane {
						data: to_cb,
						stride: s.width / 2,
					},
					cr: Plane {
						data: to_cr,
						stride: s.width / 2,
					},
				},
			)
			.unwrap();
		}
	}
	state.dst[0]
}
