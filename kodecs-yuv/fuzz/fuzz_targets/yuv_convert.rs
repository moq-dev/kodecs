#![no_main]
#![forbid(unsafe_code)]
use kodecs_yuv::*;
use libfuzzer_sys::fuzz_target;

/// Most samples in a picture, unless two rows of the width have more.
const AREA: usize = 1 << 13;

fn plane<B>(data: B, stride: usize) -> Plane<B> {
	Plane { data, stride }
}

fuzz_target!(|data: &[u8]| {
	let Some((&[w, w2, h, h2, s, t, cut, m, p], bytes)) = data.split_first_chunk() else {
		return;
	};
	if bytes.is_empty() {
		return;
	}
	let width = usize::from(u16::from_le_bytes([w, w2]));
	let height = usize::from(u16::from_le_bytes([h, h2])).min((AREA / width.max(1)).max(2));
	let size = Size { width, height };
	let color = Color {
		matrix: [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020][m as usize % 3],
		range: if m & 4 == 0 { Range::Limited } else { Range::Full },
	};
	let layout = [Packed::Rgb, Packed::Rgba, Packed::Bgra][p as usize % 3];
	// Strides and lengths that mostly do. Four bytes a pixel are enough for each plane of any format.
	let wide = (4 * width + usize::from(s)).saturating_sub(4);
	let narrow = (width + usize::from(t)).saturating_sub(4);
	let len = (wide.max(narrow) * height).saturating_sub(usize::from(cut).saturating_sub(64));
	let src: Vec<u8> = bytes.iter().copied().cycle().take(len).collect();
	let (packed, chroma) = (plane(&src[..], wide), plane(&src[..], narrow));
	let yuyv = Yuyv { plane: packed };
	let nv12 = Nv12 { y: packed, uv: chroma };
	let i420 = I420 { y: packed, cb: chroma, cr: chroma };
	let (mut a, mut b, mut c) = (vec![0; len], vec![0; len], vec![0; len]);

	for src in [Yuv::I420(i420), Yuv::Nv12(nv12), Yuv::Yuyv(yuyv)] {
		let _ = to_rgb(size, src, plane(&mut a, wide), layout, color);
	}
	for format in 0..3 {
		let dst: Yuv<&mut [u8]> = match format {
			0 => Yuv::I420(I420 { y: plane(&mut a, narrow), cb: plane(&mut b, narrow), cr: plane(&mut c, narrow) }),
			1 => Yuv::Nv12(Nv12 { y: plane(&mut a, narrow), uv: plane(&mut b, narrow) }),
			_ => Yuv::Yuyv(Yuyv { plane: plane(&mut a, wide) }),
		};
		let _ = from_rgb(size, packed, layout, dst, color);
	}
	let _ = yuyv_to_i420(size, yuyv, I420 { y: plane(&mut a, narrow), cb: plane(&mut b, narrow), cr: plane(&mut c, narrow) });
	let _ = yuyv_to_nv12(size, yuyv, Nv12 { y: plane(&mut a, narrow), uv: plane(&mut b, narrow) });
	let _ = nv12_to_i420(size, nv12, I420 { y: plane(&mut a, narrow), cb: plane(&mut b, narrow), cr: plane(&mut c, narrow) });
	let _ = i420_to_nv12(size, i420, Nv12 { y: plane(&mut a, narrow), uv: plane(&mut b, narrow) });
});
