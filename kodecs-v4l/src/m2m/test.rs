use std::cell::Cell;

use super::*;
use crate::control::{self, BitrateMode, FrameSkipMode, H264Level, H264Profile, HeaderMode};
use crate::{
	format::{Code, Field},
	FourCC,
};

const ANY: Ready = Ready::all();

/// Waits on a `poll` that reports each of `answers` in turn, returning what it was
/// asked and whether the wait slept.
fn waited(interest: Ready, answers: &[i16]) -> (io::Result<Ready>, Vec<i16>, bool) {
	let mut answers = answers.iter();
	let mut asked = Vec::new();
	let slept = Cell::new(false);
	let ready = wait(
		interest,
		|events| {
			asked.push(events);
			Ok(*answers.next().expect("the wait polled again"))
		},
		|| slept.set(true),
	);
	assert!(answers.next().is_none(), "the wait ended early");
	(ready, asked, slept.get())
}

#[test]
fn a_wait_reports_only_what_was_asked_for() {
	let all = libc::POLLIN | libc::POLLOUT | libc::POLLPRI;
	let (ready, asked, slept) = waited(ANY, &[libc::POLLIN | libc::POLLPRI | libc::POLLERR]);
	assert_eq!(ready.unwrap(), Ready::CAPTURE | Ready::SOURCE_CHANGE);
	assert_eq!((asked, slept), (vec![all], false));

	let (ready, asked, _) = waited(Ready::OUTPUT, &[libc::POLLOUT]);
	assert_eq!((ready.unwrap(), asked), (Ready::OUTPUT, vec![libc::POLLOUT]));
	let (ready, ..) = waited(Ready::OUTPUT, &[libc::POLLOUT | libc::POLLIN]);
	assert_eq!(ready.unwrap(), Ready::OUTPUT);

	let (ready, ..) = waited(ANY, &[0]);
	assert_eq!(ready.unwrap(), Ready::empty());
}

/// `POLLERR` answers every poll at once while no queue has a buffer, so asking the
/// same again would spin for the whole timeout.
#[test]
fn an_idle_codec_is_not_ready() {
	let (ready, asked, slept) = waited(ANY, &[libc::POLLERR, 0]);
	assert_eq!(ready.unwrap(), Ready::empty());
	assert_eq!(asked[1], libc::POLLPRI);
	assert!(!slept, "the second poll took the timeout");

	// An event can still come.
	let (ready, ..) = waited(ANY, &[libc::POLLERR, libc::POLLPRI]);
	assert_eq!(ready.unwrap(), Ready::SOURCE_CHANGE);
	// Nobody asked for one here.
	let (ready, asked, _) = waited(Ready::CAPTURE, &[libc::POLLERR, 0]);
	assert_eq!((ready.unwrap(), asked[1]), (Ready::empty(), 0));

	// A driver that answers so whatever it is asked.
	let (ready, _, slept) = waited(ANY, &[libc::POLLERR, libc::POLLERR]);
	assert_eq!(ready.unwrap(), Ready::empty());
	assert!(slept);
}

#[test]
fn an_unplugged_codec_fails_a_wait() {
	let gone = libc::POLLERR | libc::POLLHUP | libc::POLLPRI;
	for answers in [&[gone][..], &[libc::POLLERR, gone], &[libc::POLLNVAL]] {
		let (ready, ..) = waited(ANY, answers);
		assert_eq!(ready.unwrap_err().raw_os_error(), Some(libc::ENODEV));
	}
}

/// What each call puts in the kernel's structs, against the mock codec.
mod mocked {
	use super::*;
	use crate::v4l2::mock::codec::Codec;

	#[test]
	fn a_drain_uses_the_codecs_own_command() {
		let codec = Codec::new();
		let device = codec.device();
		let encoder = Encoder::new(&device).unwrap();
		encoder.drain().unwrap();
		encoder.resume().unwrap();
		let decoder = Decoder::new(&device).unwrap();
		decoder.drain().unwrap();
		decoder.resume().unwrap();
		assert_eq!(
			codec.state().commands,
			[
				(vidioc::VIDIOC_ENCODER_CMD, V4L2_ENC_CMD_STOP),
				(vidioc::VIDIOC_ENCODER_CMD, V4L2_ENC_CMD_START),
				(vidioc::VIDIOC_DECODER_CMD, V4L2_DEC_CMD_STOP),
				(vidioc::VIDIOC_DECODER_CMD, V4L2_DEC_CMD_START),
			]
		);
	}

	/// A request replaces the old format's sizes but not the fields it can't set.
	#[test]
	fn a_format_request_keeps_what_it_leaves_out() {
		let codec = Codec::new();
		let encoder = Encoder::new(&codec.device()).unwrap();
		{
			let old = &mut codec.state().output.format;
			old.num_planes = 3;
			old.colorspace = v4l2_colorspace_V4L2_COLORSPACE_JPEG;
			old.quantization = v4l2_quantization_V4L2_QUANTIZATION_FULL_RANGE as u8;
			old.flags = 1;
			old.plane_fmt[2].sizeimage = 77;
		}
		let nv12 = FourCC::new(b"NV12");
		let format = encoder.set_format(Queue::Output, &Request::new(64, 48, nv12)).unwrap();
		assert_eq!((format.width, format.height, format.fourcc), (64, 48, nv12));
		assert_eq!(format.planes, [Plane { stride: 0, size: 0 }]);
		assert_eq!(format.color.space, Code::Known(ColorSpace::Jpeg));
		assert_eq!(format.color.quantization, Code::Known(Quantization::Full));
		assert_eq!(
			(format.color.encoding, format.color.transfer),
			(Code::Default, Code::Default)
		);
		assert_eq!(format.field, Code::Known(Field::None));
		{
			let set = codec.state().output.format;
			assert_eq!({ set.colorspace }, v4l2_colorspace_V4L2_COLORSPACE_JPEG);
			assert_eq!(set.quantization, v4l2_quantization_V4L2_QUANTIZATION_FULL_RANGE as u8);
			assert_eq!((set.flags, set.field), (1, v4l2_field_V4L2_FIELD_NONE));
			assert_eq!({ set.plane_fmt[2].sizeimage }, 0);
		}

		let request = Request {
			size: Some(9000),
			color: Some(Color {
				space: ColorSpace::Bt2020,
				encoding: Encoding::Bt2020,
				transfer: Transfer::Pq,
				quantization: Quantization::Limited,
			}),
			..Request::new(64, 48, nv12)
		};
		assert_eq!(
			encoder.set_format(Queue::Output, &request).unwrap().planes[0].size,
			9000
		);
		let set = codec.state().output.format;
		// SAFETY: every variant is one byte.
		let encoding = unsafe { set.__bindgen_anon_1.ycbcr_enc };
		assert_eq!(
			(
				{ set.colorspace },
				u32::from(encoding),
				u32::from(set.xfer_func),
				u32::from(set.quantization)
			),
			(
				v4l2_colorspace_V4L2_COLORSPACE_BT2020,
				v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_BT2020,
				v4l2_xfer_func_V4L2_XFER_FUNC_SMPTE2084,
				v4l2_quantization_V4L2_QUANTIZATION_LIM_RANGE,
			)
		);
		// The other queue has its own.
		assert_eq!({ codec.state().capture.format.width }, 0);
	}

	#[test]
	fn a_decoder_reports_each_color_code_and_field_order() {
		let codec = Codec::new();
		let decoder = Decoder::new(&codec.device()).unwrap();
		use Code::{Default, Known, Unknown};
		for (codes, expected) in [
			((0, 0, 0, 0, 0), (Default, Default, Default, Default, Default)),
			(
				(1, 1, 1, 2, 9),
				(
					Known(ColorSpace::Smpte170m),
					Known(Encoding::Bt601),
					Known(Transfer::Bt709),
					Known(Quantization::Limited),
					Known(Field::InterlacedBt),
				),
			),
			(
				(3, 2, 1, 1, 1),
				(
					Known(ColorSpace::Bt709),
					Known(Encoding::Bt709),
					Known(Transfer::Bt709),
					Known(Quantization::Full),
					Known(Field::None),
				),
			),
			(
				(10, 6, 7, 2, 9),
				(
					Known(ColorSpace::Bt2020),
					Known(Encoding::Bt2020),
					Known(Transfer::Pq),
					Known(Quantization::Limited),
					Known(Field::InterlacedBt),
				),
			),
			(
				(u32::MAX, 255, 254, 253, 0x101),
				(
					Unknown(u32::MAX),
					Unknown(255),
					Unknown(254),
					Unknown(253),
					Unknown(0x101),
				),
			),
		] {
			{
				let raw = &mut codec.state().capture.format;
				raw.num_planes = 1;
				(
					raw.colorspace,
					raw.__bindgen_anon_1.ycbcr_enc,
					raw.xfer_func,
					raw.quantization,
					raw.field,
				) = codes;
			}
			let format = decoder.format(Queue::Capture).unwrap();
			let color = format.color;
			assert_eq!(
				(
					color.space,
					color.encoding,
					color.transfer,
					color.quantization,
					format.field
				),
				expected
			);
		}
	}

	/// A plane count past the struct's array must not index it.
	#[test]
	fn a_format_with_impossible_planes_is_refused() {
		let codec = Codec::new();
		let encoder = Encoder::new(&codec.device()).unwrap();
		for planes in [0, 9, u8::MAX] {
			codec.state().capture.format.num_planes = planes;
			let err = encoder.format(Queue::Capture).unwrap_err();
			assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{planes}");
		}
		codec.state().capture.format.num_planes = 8;
		assert_eq!(encoder.format(Queue::Capture).unwrap().planes.len(), 8);
	}

	/// `vicodec` puts every picture at the corner, so only this sees an origin.
	#[test]
	fn a_crop_keeps_its_origin() {
		let codec = Codec::new();
		let device = codec.device();
		let decoder = Decoder::new(&device).unwrap();
		assert_eq!(decoder.visible().unwrap(), None);

		let visible = Rect {
			left: 16,
			top: 8,
			width: 1888,
			height: 1072,
		};
		let encoder = Encoder::new(&device).unwrap();
		assert_eq!(encoder.set_crop(visible).unwrap(), visible);
		let set = codec.state().selection.unwrap();
		assert_eq!(
			(set.type_, set.target),
			(v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT, V4L2_SEL_TGT_CROP)
		);
		assert_eq!(decoder.visible().unwrap(), Some(visible));

		codec.state().selection.as_mut().unwrap().r.left = -1;
		assert_eq!(decoder.visible().unwrap_err().kind(), io::ErrorKind::InvalidData);
		codec.state().selection.as_mut().unwrap().r = v4l2_rect {
			left: 0,
			top: 0,
			width: 0,
			height: 0,
		};
		assert_eq!(decoder.visible().unwrap(), None);
		let far = Rect {
			top: u32::MAX,
			..visible
		};
		assert_eq!(encoder.set_crop(far).unwrap_err().kind(), io::ErrorKind::InvalidInput);
	}

	#[test]
	fn a_frame_interval_goes_to_the_output_queue() {
		let codec = Codec::new();
		let encoder = Encoder::new(&codec.device()).unwrap();
		let interval = encoder.set_frame_interval(Fraction::new(1001, 30000)).unwrap();
		assert_eq!((interval.numerator, interval.denominator), (1001, 30000));
		let parm = codec.state().parm.unwrap();
		assert_eq!(parm.type_, v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE);
		// SAFETY: an output type uses `output`.
		let set = unsafe { parm.parm.output.timeperframe };
		assert_eq!((set.numerator, set.denominator), (1001, 30000));
	}

	/// Every pending event is taken, or a caller that asks once a frame falls behind.
	#[test]
	fn a_source_change_is_taken_once() {
		let codec = Codec::new();
		let decoder = Decoder::new(&codec.device()).unwrap();
		assert!(!decoder.take_source_change().unwrap());
		let changed = V4L2_EVENT_SOURCE_CHANGE;
		codec.state().events = [changed, changed, V4L2_EVENT_EOS].into();
		// No buffer is queued, so the kernel also says POLLERR to the first poll.
		assert_eq!(decoder.wait(ANY, Duration::MAX).unwrap(), Ready::SOURCE_CHANGE);
		assert!(decoder.take_source_change().unwrap());
		assert!(!decoder.take_source_change().unwrap());

		codec.state().events = [V4L2_EVENT_EOS].into();
		assert!(!decoder.take_source_change().unwrap());
	}

	/// The bitrate and keyframe controls, which `vicodec` lacks.
	#[test]
	fn controls_reach_the_driver() {
		let codec = Codec::new();
		let device = codec.device();
		assert!(!device.has_control(control::BITRATE).unwrap());
		assert!(device.set_control(control::BITRATE, 1).is_err());

		codec.state().controls = [
			(V4L2_CID_MPEG_VIDEO_BITRATE, 0),
			(V4L2_CID_MPEG_VIDEO_FORCE_KEY_FRAME, 7),
			(V4L2_CID_MPEG_VIDEO_REPEAT_SEQ_HEADER, 0),
			(V4L2_CID_MPEG_VIDEO_H264_LEVEL, 99),
		]
		.into();
		assert!(device.has_control(control::BITRATE).unwrap());
		device.set_control(control::BITRATE, 3_000_000).unwrap();
		assert_eq!(device.control(control::BITRATE).unwrap(), 3_000_000);
		device.set_control(control::FORCE_KEY_FRAME, ()).unwrap();
		assert_eq!(codec.state().controls[&V4L2_CID_MPEG_VIDEO_FORCE_KEY_FRAME], 0);
		device.set_control(control::REPEAT_SEQUENCE_HEADER, true).unwrap();
		assert!(device.control(control::REPEAT_SEQUENCE_HEADER).unwrap());

		let unknown = device.control(control::H264_LEVEL).unwrap_err();
		assert_eq!(unknown.kind(), io::ErrorKind::InvalidData);
		device.set_control(control::H264_LEVEL, H264Level::L6_2).unwrap();
		assert_eq!(device.control(control::H264_LEVEL).unwrap(), H264Level::L6_2);
	}

	/// A camera, a single-planar codec, and a codec without streaming I/O.
	#[test]
	fn other_nodes_are_refused() {
		let codec = Codec::new();
		let device = codec.device();
		for caps in [
			V4L2_CAP_VIDEO_CAPTURE_MPLANE | V4L2_CAP_STREAMING,
			V4L2_CAP_VIDEO_M2M | V4L2_CAP_STREAMING,
			V4L2_CAP_VIDEO_M2M_MPLANE,
		] {
			codec.state().capabilities = caps;
			for err in [Encoder::new(&device).map(drop), Decoder::new(&device).map(drop)] {
				assert_eq!(err.unwrap_err().kind(), io::ErrorKind::Unsupported, "{caps:#x}");
			}
		}
	}
}

/// The kernel's menu numbers, which the ioctl passes unchecked.
#[test]
fn menus_match_the_kernels() {
	use control::sealed::Raw;

	assert_eq!(BitrateMode::Cbr.into_raw(), 1);
	assert_eq!(FrameSkipMode::Disabled.into_raw(), 0);
	assert_eq!(HeaderMode::JoinedWithFirstFrame.into_raw(), 1);
	assert_eq!(H264Profile::ConstrainedBaseline.into_raw(), 1);
	assert_eq!(H264Profile::High.into_raw(), 4);
	assert_eq!(H264Level::L4_1.into_raw(), 12);
	assert_eq!(H264Level::from_raw(12), Some(H264Level::L4_1));
	assert_eq!(H264Level::from_raw(20), None);
}

/// The first node `role` accepts, which must be there.
fn node<T>(module: &str, role: impl Fn(&Device) -> Option<T>) -> (Device, T) {
	let mut nodes = crate::context::enum_devices();
	nodes.sort_by_key(crate::context::Node::index);
	nodes
		.into_iter()
		.find_map(|node| {
			let device = Device::with_path(node.path()).ok()?;
			(device.query_caps().ok()?.driver == module).then_some(())?;
			let role = role(&device)?;
			Some((device, role))
		})
		.unwrap_or_else(|| panic!("no such {module} node; load it as .github/load-vivid.sh does"))
}

/// Against the kernel's `vicodec` virtual codec; run with `just v4l2`.
mod vicodec {
	use super::*;
	use crate::buffer::Flags;
	use crate::Timestamp;

	const TIMEOUT: Duration = Duration::from_secs(5);
	const FWHT: FourCC = FourCC::new(b"FWHT");
	const BUFFERS: NonZeroU32 = NonZeroU32::new(4).unwrap();
	/// The visible part of [`TALL`], a height the codec rounds up to 368.
	const TALL: (u32, u32) = (800, 364);
	/// The smallest picture it takes.
	const SMALL: (u32, u32) = (640, 360);

	fn offers(device: &Device, queue: Queue, fourcc: FourCC) -> bool {
		formats(device, queue).any(|format| format.unwrap().fourcc == fourcc)
	}

	fn encoder() -> (Device, Encoder) {
		node("vicodec", |device| {
			let encoder = Encoder::new(device).ok()?;
			offers(device, Queue::Capture, FWHT).then_some(encoder)
		})
	}

	fn decoder() -> (Device, Decoder) {
		node("vicodec", |device| {
			offers(device, Queue::Output, FWHT).then(|| Decoder::new(device).unwrap())
		})
	}

	/// Tightly packed planes whose values say which frame, component, row, and
	/// column they are, so a wrong offset, stride, or plane shows.
	struct Picture {
		size: (u32, u32),
		planes: [Vec<u8>; 3],
	}

	impl Picture {
		fn new(size: (u32, u32), frame: u32) -> Self {
			let plane = |div: u32, base: u32| {
				let (width, height) = (size.0 / div, size.1 / div);
				(0..height)
					.flat_map(|y| (0..width).map(move |x| (base + frame + x * 40 / width + y * 60 / height) as u8))
					.collect()
			};
			Self {
				size,
				planes: [plane(1, 40), plane(2, 60), plane(2, 130)],
			}
		}

		/// Each component's place, with its row length and packed bytes.
		fn rows(&self, layout: &Layout) -> Vec<(Component, usize, &[u8])> {
			let width = self.size.0 as usize;
			let v = layout.v.expect("a planar layout");
			let [y, u, planar_v] = &self.planes;
			vec![(layout.y, width, y), (layout.u, width / 2, u), (v, width / 2, planar_v)]
		}

		fn write(&self, layout: &Layout, buffer: &mut OutputBuffer<'_>) {
			for (at, width, bytes) in self.rows(layout) {
				let plane = buffer.plane_mut(at.plane).unwrap();
				for (row, bytes) in bytes.chunks(width).enumerate() {
					plane[at.offset + row * at.stride..][..width].copy_from_slice(bytes);
				}
			}
		}

		/// Checks that `frame` holds this picture, give or take the coding loss.
		fn check(&self, layout: &Layout, frame: &Frame<'_>) {
			for (component, (at, width, bytes)) in self.rows(layout).into_iter().enumerate() {
				let plane = frame.plane(at.plane).unwrap();
				for (row, bytes) in bytes.chunks(width).enumerate() {
					let got = &plane[at.offset + row * at.stride..][..width];
					let off = got.iter().zip(bytes).map(|(got, want)| got.abs_diff(*want)).max();
					assert!(off <= Some(12), "component {component} row {row} is off by {off:?}");
				}
			}
		}
	}

	/// One coded frame, with the timestamp it was fed under.
	struct Coded {
		timestamp: Timestamp,
		bytes: Vec<u8>,
		keyframe: bool,
	}

	fn stamp(frame: u32) -> Timestamp {
		Timestamp {
			sec: 100,
			usec: frame as libc::time_t,
		}
	}

	/// An encoder with both queues open, not started.
	struct Session {
		device: Device,
		encoder: Encoder,
		layout: Layout,
		used: Vec<usize>,
		size: (u32, u32),
		output: Output,
		capture: Capture,
	}

	impl Session {
		fn new(size: (u32, u32)) -> Self {
			let (device, encoder) = encoder();
			let coded = Request {
				size: Some(1 << 20),
				..Request::new(size.0, size.1, FWHT)
			};
			assert_eq!(encoder.set_format(Queue::Capture, &coded).unwrap().fourcc, FWHT);
			let raw = Request {
				color: Some(Color {
					space: ColorSpace::Bt709,
					encoding: Encoding::Bt709,
					transfer: Transfer::Bt709,
					quantization: Quantization::Limited,
				}),
				..Request::new(size.0, size.1, FourCC::new(b"YU12"))
			};
			let raw = encoder.set_format(Queue::Output, &raw).unwrap();
			assert_eq!(raw.field, Code::Known(Field::None));
			assert_eq!(raw.color.space, Code::Known(ColorSpace::Bt709));
			assert_eq!(raw.color.encoding, Code::Known(Encoding::Bt709));
			assert_eq!(raw.color.transfer, Code::Known(Transfer::Bt709));
			assert_eq!(raw.color.quantization, Code::Known(Quantization::Limited));
			assert_eq!(raw, encoder.format(Queue::Output).unwrap());
			let visible = encoder.set_crop(Rect::new(size.0, size.1)).unwrap();
			assert_eq!(visible, Rect::new(size.0, size.1));
			Self {
				layout: Layout::new(&raw, visible).unwrap(),
				used: raw.planes.iter().map(|plane| plane.size as usize).collect(),
				size,
				output: encoder.output(BUFFERS).unwrap(),
				capture: encoder.capture(BUFFERS).unwrap(),
				encoder,
				device,
			}
		}

		fn start(&mut self) {
			self.output.start().unwrap();
			self.capture.start().unwrap();
		}

		/// Takes what is ready, waiting for at least one thing, and returns whether
		/// the drain has ended.
		fn collect(&mut self, coded: &mut Vec<Coded>) -> bool {
			let ready = self.encoder.wait(Ready::CAPTURE | Ready::OUTPUT, TIMEOUT).unwrap();
			assert!(!ready.is_empty(), "the encoder stalled");
			while let Some(metadata) = self.output.reclaim().unwrap() {
				assert!(!metadata.flags.contains(Flags::ERROR));
			}
			loop {
				match self.capture.dequeue().unwrap() {
					Dequeue::Frame(frame) => {
						let metadata = frame.metadata();
						assert!(!metadata.flags.contains(Flags::ERROR));
						let bytes = frame.plane(0).unwrap().to_vec();
						// The encoder leaves `Flags::KEYFRAME` unset. The frame's own header
						// has the flag, V4L2_FWHT_FL_I_FRAME of the sixth big-endian word.
						let flags = u32::from_be_bytes(*bytes[20..].first_chunk().unwrap());
						coded.push(Coded {
							timestamp: metadata.timestamp,
							keyframe: flags & (1 << 10) != 0,
							bytes,
						});
					}
					Dequeue::Empty => return false,
					Dequeue::Ended => return true,
				}
			}
		}

		fn feed(&mut self, frame: u32) {
			let picture = Picture::new(self.size, frame);
			let mut buffer = self.output.buffer().expect("a free buffer");
			picture.write(&self.layout, &mut buffer);
			buffer.queue(&self.used, stamp(frame)).unwrap();
		}

		/// Encodes `frames`, and drains.
		fn encode(&mut self, frames: std::ops::Range<u32>) -> Vec<Coded> {
			let mut coded = Vec::new();
			for frame in frames {
				while self.output.buffer().is_none() {
					self.collect(&mut coded);
				}
				self.feed(frame);
			}
			self.encoder.drain().unwrap();
			while !self.collect(&mut coded) {}
			coded
		}
	}

	fn encode(size: (u32, u32), frames: std::ops::Range<u32>) -> Vec<Coded> {
		let mut session = Session::new(size);
		session.start();
		session.encode(frames)
	}

	/// A decoder with its output queue started, and the pictures expected of it.
	struct Playback {
		device: Device,
		decoder: Decoder,
		output: Output,
		/// The capture queue and its layout, once the size is known.
		capture: Option<(Capture, Layout, (u32, u32))>,
		/// The picture size and number of each frame decoded.
		decoded: Vec<((u32, u32), u32)>,
	}

	impl Playback {
		fn new() -> Self {
			let (device, decoder) = decoder();
			let coded = Request {
				size: Some(1 << 20),
				..Request::new(1920, 1088, FWHT)
			};
			decoder.set_format(Queue::Output, &coded).unwrap();
			let mut output = decoder.output(BUFFERS).unwrap();
			output.start().unwrap();
			Self {
				device,
				decoder,
				output,
				capture: None,
				decoded: Vec::new(),
			}
		}

		fn feed(&mut self, coded: &Coded) {
			while self.output.buffer().is_none() {
				self.step();
			}
			let mut buffer = self.output.buffer().unwrap();
			buffer.plane_mut(0).unwrap()[..coded.bytes.len()].copy_from_slice(&coded.bytes);
			buffer.queue(&[coded.bytes.len()], coded.timestamp).unwrap();
		}

		/// Takes what is ready, waiting for at least one thing, and returns whether
		/// the sequence has ended.
		fn step(&mut self) -> bool {
			let ready = self.decoder.wait(ANY, TIMEOUT).unwrap();
			assert!(!ready.is_empty(), "the decoder stalled");
			while self.output.reclaim().unwrap().is_some() {}
			if self.decoder.take_source_change().unwrap() {
				// Every picture of the old size comes out before the new queue.
				while self.capture.is_some() && !self.pictures() {
					assert!(!self.decoder.wait(Ready::CAPTURE, TIMEOUT).unwrap().is_empty());
				}
				self.negotiate();
				return false;
			}
			self.pictures()
		}

		fn negotiate(&mut self) {
			drop(self.capture.take());
			let yu12 = FourCC::new(b"YU12");
			let default = self.decoder.format(Queue::Capture).unwrap();
			assert!(offers(&self.device, Queue::Capture, yu12));
			let request = Request::new(default.width, default.height, yu12);
			let format = self.decoder.set_format(Queue::Capture, &request).unwrap();
			let visible = self.decoder.visible().unwrap().expect("vicodec reports one");
			let buffers = self.device.control(control::MIN_BUFFERS_FOR_CAPTURE).unwrap() as u32 + 1;
			let mut capture = self.decoder.capture(NonZeroU32::new(buffers).unwrap()).unwrap();
			capture.start().unwrap();
			let layout = Layout::new(&format, visible).unwrap();
			self.capture = Some((capture, layout, (visible.width, visible.height)));
		}

		/// Takes every picture ready, checking each, and returns whether the sequence
		/// has ended.
		fn pictures(&mut self) -> bool {
			let Some((capture, layout, size)) = &mut self.capture else {
				return false;
			};
			loop {
				match capture.dequeue().unwrap() {
					Dequeue::Frame(frame) => {
						let metadata = frame.metadata();
						assert!(!metadata.flags.contains(Flags::ERROR));
						let number = metadata.timestamp.usec as u32;
						assert_eq!(metadata.timestamp, stamp(number));
						Picture::new(*size, number).check(layout, &frame);
						self.decoded.push((*size, number));
					}
					Dequeue::Empty => return false,
					Dequeue::Ended => return true,
				}
			}
		}

		fn drain(&mut self) {
			self.decoder.drain().unwrap();
			while !self.step() {}
			while self.output.reclaim().unwrap().is_some() {}
		}
	}

	/// Pictures survive encoding and decoding with their timestamps, through more
	/// frames than there are buffers, and only their visible rows come back.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn pictures_round_trip_without_their_padding() {
		let coded = encode(TALL, 0..20);
		assert_eq!(coded.len(), 20);
		assert!(coded[0].keyframe);
		assert!(!coded[1].keyframe);

		let mut playback = Playback::new();
		for frame in &coded {
			playback.feed(frame);
		}
		playback.drain();
		assert_eq!(playback.decoded, (0..20).map(|frame| (TALL, frame)).collect::<Vec<_>>());
		let format = playback.decoder.format(Queue::Capture).unwrap();
		assert_eq!((format.width, format.height), (800, 368));
	}

	/// No picture is lost on either side of a change, even with the new size's
	/// frames queued before it is noticed.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn a_resolution_change_loses_no_picture() {
		let mut playback = Playback::new();
		let mut expected = Vec::new();
		for (size, frames) in [(SMALL, 0..7), (TALL, 7..14), (SMALL, 14..21)] {
			expected.extend(frames.clone().map(|frame| (size, frame)));
			for frame in &encode(size, frames) {
				playback.feed(frame);
			}
		}
		// The end of a size's pictures looks like the end of the drain, so drain
		// again until one returns nothing new.
		loop {
			let before = playback.decoded.len();
			playback.drain();
			playback.decoder.resume().unwrap();
			if playback.decoded.len() == before {
				break;
			}
		}
		assert_eq!(playback.decoded, expected);
	}

	/// A drained codec picks up where it left off, and one that is stopped and
	/// started begins a new stream.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn a_drained_encoder_resumes_and_a_stopped_one_restarts() {
		let mut session = Session::new(SMALL);
		// The first picture goes in before the queues start, as bcm2835-codec needs.
		session.feed(0);
		session.start();
		let first = session.encode(1..4);
		assert_eq!(first.len(), 4);

		// Drained, it holds what it is fed without coding it.
		session.feed(4);
		assert!(matches!(session.capture.dequeue().unwrap(), Dequeue::Ended));
		let timeout = Duration::from_millis(20);
		assert!(session.encoder.wait(Ready::OUTPUT, timeout).unwrap().is_empty());
		session.encoder.resume().unwrap();
		// The kernel looks for work when a buffer is queued, not on START.
		session.feed(5);
		assert_eq!(session.encoder.wait(Ready::OUTPUT, TIMEOUT).unwrap(), Ready::OUTPUT);
		assert_eq!(session.output.reclaim().unwrap().unwrap().timestamp, stamp(4));
		// What it coded can't be dequeued: through at least Linux 7.3, vicodec's START
		// clears `has_stopped` before testing it, so the queue stays ended until it
		// restarts. The mock covers the rest.

		session.output.stop().unwrap();
		session.capture.stop().unwrap();
		assert_eq!(session.output.queued(), 0);
		session.start();
		let third = session.encode(7..10);
		assert_eq!(third.len(), 3);
		assert!(third[0].keyframe, "a restarted encoder begins again");

		let mut playback = Playback::new();
		for frame in first.iter().chain(&third) {
			playback.feed(frame);
		}
		playback.drain();
		assert_eq!(playback.decoded.len(), 7);
	}

	/// The seek sequence: a decoder stopped mid-stream forgets what it held, and
	/// takes up a new stream.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn a_stopped_decoder_seeks() {
		let mut playback = Playback::new();
		for frame in &encode(SMALL, 0..6) {
			playback.feed(frame);
		}
		while playback.decoded.is_empty() {
			playback.step();
		}
		playback.output.stop().unwrap();
		assert_eq!(playback.output.queued(), 0);
		let (capture, ..) = playback.capture.as_mut().unwrap();
		capture.stop().unwrap();
		capture.start().unwrap();
		playback.output.start().unwrap();
		playback.decoded.clear();
		// Whether the old stream's change was still pending is no matter here.
		playback.decoder.take_source_change().unwrap();

		for frame in &encode(SMALL, 50..56) {
			playback.feed(frame);
		}
		playback.drain();
		assert_eq!(
			playback.decoded,
			(50..56).map(|frame| (SMALL, frame)).collect::<Vec<_>>()
		);
	}

	/// The kernel answers `POLLERR` at once here; a wait that took it for readiness
	/// would return before its timeout.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn an_idle_codec_waits_out_the_timeout() {
		let playback = Playback::new();
		let raw = playback.device.handle.poll(libc::POLLIN, None).unwrap();
		assert_eq!(raw, libc::POLLERR);

		let start = Instant::now();
		let timeout = Duration::from_millis(50);
		for interest in [ANY, Ready::CAPTURE] {
			assert!(playback.decoder.wait(interest, timeout).unwrap().is_empty());
		}
		assert!(start.elapsed() >= 2 * timeout);
	}

	/// A finished output buffer is ready for as long as nobody takes it, which must
	/// not wake a wait for something else.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn a_wait_ignores_what_it_was_not_asked_for() {
		let coded = encode(SMALL, 0..1);
		let mut playback = Playback::new();
		// Too short to hold a header, so the codec takes it and reports no change.
		let mut buffer = playback.output.buffer().unwrap();
		buffer.plane_mut(0).unwrap()[..4].fill(0);
		buffer.queue(&[4], stamp(0)).unwrap();
		assert_eq!(playback.decoder.wait(ANY, TIMEOUT).unwrap(), Ready::OUTPUT);
		let timeout = Duration::from_millis(20);
		assert!(playback.decoder.wait(Ready::SOURCE_CHANGE, timeout).unwrap().is_empty());

		playback.feed(&coded[0]);
		assert_eq!(
			playback.decoder.wait(Ready::SOURCE_CHANGE, TIMEOUT).unwrap(),
			Ready::SOURCE_CHANGE
		);
	}

	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn controls_read_back() {
		let session = Session::new(SMALL);
		let device = &session.device;
		assert!(device.has_control(control::GOP_SIZE).unwrap());
		device.set_control(control::GOP_SIZE, 5).unwrap();
		assert_eq!(device.control(control::GOP_SIZE).unwrap(), 5);
		// The driver takes at most 16, and clamps.
		device.set_control(control::GOP_SIZE, 1000).unwrap();
		assert_eq!(device.control(control::GOP_SIZE).unwrap(), 16);

		assert!(!device.has_control(control::BITRATE).unwrap());
		assert!(!device.has_control(control::FORCE_KEY_FRAME).unwrap());
		assert_eq!(
			device.set_control(control::BITRATE, 1).unwrap_err().raw_os_error(),
			Some(libc::EINVAL)
		);
	}

	/// A second queue would free the first's buffers.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn a_held_queue_refuses_another() {
		let mut session = Session::new(SMALL);
		let busy = session.encoder.output(BUFFERS).map(drop).unwrap_err();
		assert_eq!(busy.kind(), io::ErrorKind::ResourceBusy);
		// The driver keeps a format its buffers were made for.
		let larger = Request::new(1280, 720, FourCC::new(b"YU12"));
		let busy = session.encoder.set_format(Queue::Output, &larger).unwrap_err();
		assert_eq!(busy.kind(), io::ErrorKind::ResourceBusy);

		session.start();
		assert_eq!(session.encode(0..2).len(), 2);
		let Session { encoder, output, .. } = session;
		drop(output);
		drop(encoder.output(BUFFERS).unwrap());
	}

	/// Neither an encoder nor a stateless decoder reports source changes.
	#[test]
	#[ignore = "requires the vicodec kernel module (.github/load-vivid.sh)"]
	fn only_a_stateful_decoder_decodes() {
		let (device, _) = encoder();
		let err = Decoder::new(&device).map(drop).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

		let stateless = FourCC::new(b"SFWH");
		let (device, ()) = node("vicodec", |device| {
			offers(device, Queue::Output, stateless).then_some(())
		});
		let err = Decoder::new(&device).map(drop).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
	}
}

/// Against the kernel's `vivid` virtual camera, whose multi-planar node splits
/// planes and puts headers ahead of them, as `vicodec` never does.
mod vivid {
	use super::*;

	const TIMEOUT: Duration = Duration::from_secs(5);

	#[test]
	#[ignore = "requires the vivid kernel module (.github/load-vivid.sh)"]
	fn a_camera_is_not_a_codec() {
		let err = Encoder::new(&crate::io::vivid_node()).map(drop).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::Unsupported);
	}

	/// `NV16M` has a header ahead of luma and none ahead of chroma, and `NV61M` the
	/// reverse. The driver leaves the header's bytes at zero, darker than any
	/// sample.
	#[test]
	#[ignore = "requires the vivid kernel module (.github/load-vivid.sh)"]
	fn split_planes_skip_their_headers() {
		const HEADER: usize = 128;
		let (device, ()) = node("vivid", |device| {
			let capture = capability::Flags::VIDEO_CAPTURE_MPLANE;
			let caps = device.query_caps().unwrap().capabilities;
			caps.contains(capture).then_some(())
		});
		let codec = Codec {
			handle: device.handle.clone(),
		};
		for (fourcc, header) in [(b"NM16", [HEADER, 0]), (b"NM61", [0, HEADER])] {
			let request = Request::new(320, 180, FourCC::new(fourcc));
			let format = codec.set_format(Queue::Capture, &request).unwrap();
			assert_eq!((format.fourcc, format.planes.len()), (request.fourcc, 2));

			let mut capture = Capture::new(&codec.handle, NonZeroU32::new(4).unwrap()).unwrap();
			capture.start().unwrap();
			let mut frames = 0;
			while frames < 8 {
				// This poll is the camera's own, but answers as a codec's does.
				assert_eq!(codec.wait(Ready::CAPTURE, TIMEOUT).unwrap(), Ready::CAPTURE);
				let Dequeue::Frame(frame) = capture.dequeue().unwrap() else {
					panic!("vivid was ready without a frame");
				};
				assert_eq!(frame.planes(), 2);
				for (plane, header) in header.into_iter().enumerate() {
					let bytes = frame.plane(plane).unwrap();
					let stride = format.planes[plane].stride as usize;
					assert_eq!(bytes.len(), stride * 180, "plane {plane}");
					// The last row is a colour bar with no text over it, and as bright as
					// it gets on the left.
					let used = frame.metadata().flags;
					assert!(!used.contains(crate::buffer::Flags::ERROR));
					assert!(
						bytes[..8].iter().all(|byte| *byte >= 16),
						"a header of {header} was not skipped"
					);
				}
				frames += 1;
			}
		}
	}
}
