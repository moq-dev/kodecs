#![no_main]
#![forbid(unsafe_code)]
use kodecs_yuv::*;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	let Some((&[w, h, s, t, m, p], bytes)) = data.split_first_chunk() else {
		return;
	};
	let size = Size { width: w.into(), height: h.into() };
	let color = Color {
		matrix: [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020][m as usize % 3],
		range: if m & 4 == 0 { Range::Limited } else { Range::Full },
	};
	let layout = [Packed::Rgb, Packed::Rgba, Packed::Bgra][p as usize % 3];
	let packed = Plane { data: bytes, stride: s as usize * 4 };
	let chroma = Plane { data: bytes, stride: t.into() };
	let yuyv = Yuyv { plane: packed };
	let nv12 = Nv12 { y: packed, uv: chroma };
	let src = if p & 4 == 0 { Yuv::Yuyv(yuyv) } else { Yuv::Nv12(nv12) };
	let mut out = vec![0; bytes.len()];
	let _ = to_rgb(size, src, Plane { data: &mut out, stride: t as usize * 4 }, layout, color);
	let mut u = vec![0; bytes.len()];
	let mut v = u.clone();
	let stride = t.into();
	fn planar<'a>(y: &'a mut [u8], u: &'a mut [u8], v: &'a mut [u8], stride: usize) -> I420<&'a mut [u8]> {
		I420 {
		y: Plane { data: y, stride },
		cb: Plane { data: u, stride },
		cr: Plane { data: v, stride },
	}
	}
	let _ = from_rgb(size, packed, layout, Yuv::I420(planar(&mut out, &mut u, &mut v, stride)), color);
	if p & 4 == 0 {
		let _ = yuyv_to_i420(size, yuyv, planar(&mut out, &mut u, &mut v, stride));
	} else {
		let _ = nv12_to_i420(size, nv12, planar(&mut out, &mut u, &mut v, stride));
	}
	let dst = Nv12 {
		y: Plane { data: out.as_mut_slice(), stride },
		uv: Plane { data: u.as_mut_slice(), stride },
	};
	if p & 4 == 0 {
		let _ = yuyv_to_nv12(size, yuyv, dst);
	} else {
		let _ = i420_to_nv12(size, I420 { y: packed, cb: chroma, cr: chroma }, dst);
	}
});
