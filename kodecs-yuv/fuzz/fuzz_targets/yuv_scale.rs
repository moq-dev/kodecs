#![no_main]
#![forbid(unsafe_code)]
use kodecs_yuv::*;
use libfuzzer_sys::fuzz_target;

/// Most samples in a picture, unless two rows of the width have more.
const AREA: usize = 1 << 13;

/// Any width, and as much of the height as fits. Most sides are short, since those run faster.
fn size(width: [u8; 2], height: [u8; 2]) -> Size {
	let [width, height] = [width, height].map(|n| {
		let n = u16::from_le_bytes(n);
		usize::from(n >> (n % 16)) + 1
	});
	Size { width, height: height.min((AREA / width).max(2)) }
}

fn plane<B>(data: B, stride: usize) -> Plane<B> {
	Plane { data, stride }
}

fuzz_target!(|data: &[u8]| {
	let Some((&[w, w2, h, h2, x, x2, y, y2, s, t, cut, f], bytes)) = data.split_first_chunk() else { return; };
	if bytes.is_empty() {
		return;
	}
	let (mut input, mut output) = (size([w, w2], [h, h2]), size([x, x2], [y, y2]));
	// Every output row filters whole source rows, so a wide source and a tall output would take seconds together.
	output.height = output.height.min(((1 << 18) / input.width).max(2));
	let filter = if f & 1 == 0 { Filter::Bilinear } else { Filter::CatmullRom };
	let layout = [Packed::Rgb, Packed::Rgba, Packed::Bgra][f as usize / 2 % 3];
	let channels = if layout == Packed::Rgb { 3 } else { 4 };
	// Mostly even sides, which 4:2:0 needs, and strides and lengths that mostly do.
	if f & 8 == 0 {
		for side in [&mut input.width, &mut input.height, &mut output.width, &mut output.height] {
			*side = side.next_multiple_of(2);
		}
	}
	let (s, t) = (usize::from(s), usize::from(t));
	let from = (input.width * channels + s).saturating_sub(4);
	let to = (output.width * channels + t).saturating_sub(4);
	let cut = usize::from(cut).saturating_sub(64);
	let src: Vec<u8> = bytes.iter().copied().cycle().take((from * input.height).saturating_sub(cut)).collect();
	let mut a = vec![0; (to * output.height).saturating_sub(cut)];

	if let Ok(mut scaler) = PackedScaler::new(input, output, filter) {
		let _ = scaler.scale(plane(&src, from), plane(&mut a, to), layout);
	}
	if let Ok(mut scaler) = YuvScaler::new(input, output, filter) {
		let (mut b, mut c) = (a.clone(), a.clone());
		let (from, to) = (input.width + s % 8, output.width + t % 8);
		let nv12 = Nv12 { y: plane(&src[..], from), uv: plane(&src[..], from) };
		let _ = scaler.scale_nv12(nv12, Nv12 { y: plane(&mut a, to), uv: plane(&mut b, to) });
		let i420 = I420 { y: plane(&src[..], from), cb: plane(&src[..], from / 2), cr: plane(&src[..], from) };
		let _ = scaler.scale_i420(i420, I420 { y: plane(&mut a, to), cb: plane(&mut b, to / 2), cr: plane(&mut c, to) });
	}
});
