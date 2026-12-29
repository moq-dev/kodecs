#![no_main]
#![forbid(unsafe_code)]
use kodecs_yuv::*;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	let Some((&[w, h, x, y, s, t, f], bytes)) = data.split_first_chunk() else { return; };
	let input = Size { width: w.into(), height: h.into() };
	let output = Size { width: x.into(), height: y.into() };
	let src = Nv12 { y: Plane { data: bytes, stride: s.into() }, uv: Plane { data: bytes, stride: t.into() } };
	let mut a = vec![0; bytes.len()]; let mut b = a.clone();
	let dst = Nv12 { y: Plane { data: a.as_mut_slice(), stride: t.into() }, uv: Plane { data: &mut b, stride: s.into() } };
	let filter = if f & 1 == 0 { Filter::Bilinear } else { Filter::CatmullRom };
	if let Ok(mut scaler) = YuvScaler::new(input, output, filter) {
		let _ = scaler.scale_nv12(src, dst);
	}
	let layout = [Packed::Rgb, Packed::Rgba, Packed::Bgra][f as usize / 2 % 3];
	if let Ok(mut scaler) = PackedScaler::new(input, output, filter) { let _ = scaler.scale(Plane { data: bytes, stride: s as usize * 4 }, Plane { data: a.as_mut_slice(), stride: t as usize * 4 }, layout); }
});
