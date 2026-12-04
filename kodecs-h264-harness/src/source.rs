//! The raw camera and screen captures the encoders take, read from the y4m files of the
//! `source-<name>` inputs, which only an explicit `just fetch` downloads.

use std::path::Path;

use crate::{Error, Picture, Plane, Result, inputs};

/// The sizes each source holds, as `clips/sources.sh` scales it.
const SIZES: [&str; 2] = ["1080p", "720p"];

/// Every source, by name, such as `camera-1080p`.
pub fn sources() -> Vec<String> {
	inputs::all()
		.filter_map(|input| input.name.strip_prefix("source-"))
		.flat_map(|source| SIZES.map(|size| format!("{source}-{size}")))
		.collect()
}

/// An 8-bit I420 frame, its planes packed without padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
	/// Luma width in pixels.
	pub width: usize,
	/// Luma height in pixels.
	pub height: usize,
	/// Y, then Cb, then Cr, each `size(index)` samples.
	pub data: Vec<u8>,
}

impl Frame {
	/// Copies `picture`.
	pub fn copy(picture: &Picture<'_>) -> Self {
		let mut data = Vec::with_capacity(picture.i420_len());
		picture.write_i420(&mut data);
		Self {
			width: picture.width,
			height: picture.height,
			data,
		}
	}

	/// The frame as a [`Picture`] tagged `id`, as an encoder takes it.
	pub fn picture(&self, id: u64) -> Picture<'_> {
		let luma = self.width * self.height;
		let chroma = self.width.div_ceil(2) * self.height.div_ceil(2);
		let (y, rest) = self.data.split_at(luma);
		let (u, v) = rest.split_at(chroma);
		let plane = |data, stride| Plane { data, stride };
		Picture {
			id,
			width: self.width,
			height: self.height,
			planes: [
				plane(y, self.width),
				plane(u, self.width.div_ceil(2)),
				plane(v, self.width.div_ceil(2)),
			],
		}
	}

	/// Plane `index`'s samples.
	pub fn plane(&self, index: usize) -> &[u8] {
		let luma = self.width * self.height;
		let chroma = self.width.div_ceil(2) * self.height.div_ceil(2);
		match index {
			0 => &self.data[..luma],
			1 => &self.data[luma..luma + chroma],
			_ => &self.data[luma + chroma..],
		}
	}
}

/// A raw capture: its frames and their rate.
#[derive(Debug, Clone)]
pub struct Source {
	/// Its name, such as `camera-1080p`.
	pub name: String,
	/// Frames per second, as a numerator and denominator.
	pub fps: (u32, u32),
	/// Every frame, in display order.
	pub frames: Vec<Frame>,
}

impl Source {
	/// Reads source `name`, such as `camera-1080p`, where `just fetch` put it.
	pub fn open(name: &str) -> Result<Self> {
		let (source, _) = name
			.rsplit_once('-')
			.filter(|(_, size)| SIZES.contains(size))
			.ok_or_else(|| Error::Missing(format!("{name} names no source")))?;
		let path = inputs::find(&format!("source-{source}"))?.file(&format!("{name}.y4m"))?;
		let bytes = std::fs::read(&path).map_err(|source| Error::Io {
			path: path.clone(),
			source,
		})?;
		let (fps, frames) = y4m(&bytes).map_err(|detail| invalid(&path, detail))?;
		Ok(Self {
			name: name.to_string(),
			fps,
			frames,
		})
	}
}

/// Parses a y4m stream of progressive 8-bit 4:2:0 frames.
fn y4m(mut bytes: &[u8]) -> std::result::Result<((u32, u32), Vec<Frame>), String> {
	let header = std::str::from_utf8(line(&mut bytes)?).map_err(|_| "a header that isn't UTF-8")?;
	let mut fields = header.split(' ');
	if fields.next() != Some("YUV4MPEG2") {
		return Err("no YUV4MPEG2 signature".into());
	}
	let (mut width, mut height, mut fps) = (None, None, None);
	for field in fields {
		let (tag, value) = field.split_at(1);
		let number = |value: &str| value.parse::<u32>().map_err(|_| format!("a bad {tag} field: {value}"));
		match tag {
			"W" => width = Some(number(value)? as usize),
			"H" => height = Some(number(value)? as usize),
			"F" => {
				let (num, den) = value.split_once(':').ok_or("a frame rate without its denominator")?;
				fps = Some((number(num)?, number(den)?));
			}
			"I" if value != "p" => return Err(format!("interlacing {value}; only progressive is read")),
			// Every 4:2:0 siting is the same layout; anything else is another one.
			"C" if !value.starts_with("420") || value.contains("p1") => {
				return Err(format!("colorspace {value}; only 8-bit 4:2:0 is read"));
			}
			_ => {}
		}
	}
	let (Some(width), Some(height), Some(fps)) = (width, height, fps) else {
		return Err("a header without its width, height, or frame rate".into());
	};
	if width == 0 || height == 0 || fps.0 == 0 || fps.1 == 0 {
		return Err("an empty size or frame rate".into());
	}
	let len = width * height + 2 * width.div_ceil(2) * height.div_ceil(2);
	let mut frames = Vec::new();
	while !bytes.is_empty() {
		let tag = line(&mut bytes)?;
		if !tag.starts_with(b"FRAME") {
			return Err(format!("frame {} has no FRAME tag", frames.len()));
		}
		if bytes.len() < len {
			return Err(format!("frame {} is cut short", frames.len()));
		}
		let (data, rest) = bytes.split_at(len);
		bytes = rest;
		frames.push(Frame {
			width,
			height,
			data: data.to_vec(),
		});
	}
	Ok((fps, frames))
}

/// The next line of `bytes`, without its end, which it consumes too.
fn line<'a>(bytes: &mut &'a [u8]) -> std::result::Result<&'a [u8], String> {
	let end = bytes.iter().position(|&b| b == b'\n').ok_or("a line without its end")?;
	let (line, rest) = bytes.split_at(end);
	*bytes = &rest[1..];
	Ok(line)
}

fn invalid(path: &Path, detail: String) -> Error {
	Error::Io {
		path: path.to_path_buf(),
		source: std::io::Error::new(std::io::ErrorKind::InvalidData, detail),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_frames() {
		let mut stream = b"YUV4MPEG2 W3 H2 F30:1 Ip A1:1 C420jpeg XCOLORRANGE=LIMITED\n".to_vec();
		for frame in 0..2u8 {
			stream.extend_from_slice(b"FRAME\n");
			// 3x2 luma and 2x1 of each chroma plane.
			stream.extend((0..10).map(|sample| frame * 10 + sample));
		}
		let (fps, frames) = y4m(&stream).unwrap();
		assert_eq!(fps, (30, 1));
		assert_eq!(frames.len(), 2);
		let frame = &frames[1];
		assert_eq!((frame.width, frame.height), (3, 2));
		assert_eq!(frame.plane(0), [10, 11, 12, 13, 14, 15]);
		assert_eq!(frame.plane(1), [16, 17]);
		assert_eq!(frame.plane(2), [18, 19]);
		assert_eq!(Frame::copy(&frame.picture(7)), *frame);
	}

	#[test]
	fn refuses_other_layouts() {
		for header in [
			"YUV4MPEG2 W2 H2 F30:1 It C420jpeg\n",
			"YUV4MPEG2 W2 H2 F30:1 C444\n",
			"YUV4MPEG2 W2 H2 F30:1 C420p10\n",
			"YUV4MPEG2 W2 H2 C420\n",
		] {
			assert!(y4m(header.as_bytes()).is_err(), "{header}");
		}
		let short = b"YUV4MPEG2 W2 H2 F30:1\nFRAME\n\x00\x00";
		assert!(y4m(short).is_err());
	}
}
