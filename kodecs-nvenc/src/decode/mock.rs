//! A scripted NVDEC: its parser runs the callbacks each packet's script lists, and its decoders
//! remember what was decoded into each surface, on a [`cuda::mock`](crate::cuda::mock) device.

use core::ffi::{c_int, c_uint, c_ulonglong};
use std::{
	cell::RefCell,
	collections::{BTreeMap, VecDeque},
	sync::Arc,
};

use super::ulong;
use crate::{
	cuda::{Size, Status, lock, mock::Mock},
	cuvid::Api,
	sys::{
		cuviddec::{
			CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDPICPARAMS, CUVIDPROCPARAMS, CUVIDRECONFIGUREDECODERINFO,
			CUvideodecoder, cudaVideoChromaFormat, cudaVideoCodec, cudaVideoDeinterlaceMode,
		},
		nvcuvid::{
			CUVIDAV1SEQHDR, CUVIDEOFORMAT, CUVIDEOFORMATEX, CUVIDPARSERDISPINFO, CUVIDPARSERPARAMS,
			CUVIDSOURCEDATAPACKET, CUvideopacketflags, CUvideoparser,
		},
	},
};

/// A callback for a packet to make.
#[derive(Debug, Clone, Copy)]
pub(super) enum Event {
	Sequence(Format),
	/// Decode a picture filled with `luma` into surface `index`.
	Decode {
		index: c_int,
		luma: u8,
		second_field: bool,
	},
	Display(c_int),
	/// The null picture that marks the end of the stream.
	End,
}

pub(super) fn decode(index: c_int, luma: u8) -> Event {
	Event::Decode {
		index,
		luma,
		second_field: false,
	}
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Format {
	pub coded: Size,
	/// Left, top, right, and bottom.
	pub crop: [c_int; 4],
	pub surfaces: u8,
	pub bit_depth: u8,
	pub chroma: cudaVideoChromaFormat,
	pub progressive: bool,
	/// AV1's maximum size.
	pub max: Option<Size>,
}

impl Format {
	pub(super) fn new(width: u32, height: u32) -> Self {
		Self {
			coded: Size::new(width, height),
			crop: [0, 0, width as c_int, height as c_int],
			surfaces: 4,
			bit_depth: 8,
			chroma: cudaVideoChromaFormat::cudaVideoChromaFormat_420,
			progressive: true,
			max: None,
		}
	}
}

/// What a decoder object holds.
#[derive(Debug, Clone)]
struct Object {
	target: Size,
	/// The luma of the picture in each surface.
	surfaces: BTreeMap<c_int, u8>,
}

impl Object {
	/// Nothing is decoded into it yet.
	fn new(target: Size) -> Self {
		Self {
			target,
			surfaces: BTreeMap::new(),
		}
	}
}

#[derive(Default)]
pub(super) struct Driver {
	/// Where pictures are mapped.
	pub device: Option<Arc<Mock>>,
	/// Each packet's callbacks; none once empty.
	pub packets: VecDeque<Vec<Event>>,
	/// Every driver call but the capability queries, in order.
	pub calls: Vec<&'static str>,
	/// The next calls to fail, by name.
	pub fail: Vec<&'static str>,
	/// How often the capabilities were asked for.
	pub queries: usize,
	/// What decoders were created and reconfigured with.
	pub created: Vec<CUVIDDECODECREATEINFO>,
	pub reconfigured: Vec<CUVIDRECONFIGUREDECODERINFO>,
	/// How pictures were post-processed.
	pub processed: Vec<CUVIDPROCPARAMS>,
	/// The surface count the last sequence callback returned.
	pub surfaces: c_int,
	/// A malformed pitch to return on the next successful map.
	pub bad_pitch: Option<u32>,
	parsers: BTreeMap<usize, CUVIDPARSERPARAMS>,
	objects: BTreeMap<usize, Object>,
	/// Each output surface not yet unmapped, by address, with its decoder and the decode surface it
	/// was made from.
	pub mapped: BTreeMap<u64, (usize, c_int)>,
	/// The most decoders and mapped surfaces there ever were at once.
	pub peak: (usize, usize),
	handles: usize,
}

thread_local! {
	static DRIVER: RefCell<Driver> = RefCell::new(Driver::default());
}

/// Read or script the current thread's driver.
pub(super) fn driver<R>(f: impl FnOnce(&mut Driver) -> R) -> R {
	DRIVER.with(|driver| f(&mut driver.borrow_mut()))
}

/// Forget every earlier test, and return the device its decoders will use.
pub(super) fn reset() -> Arc<Mock> {
	reset_to(Mock::new())
}

/// Forget every earlier use of the driver, whose decoders will use `device`.
pub(super) fn reset_to(device: Arc<Mock>) -> Arc<Mock> {
	driver(|driver| {
		*driver = Driver {
			device: Some(device.clone()),
			..Driver::default()
		}
	});
	device
}

const OK: Status = Status(0);
const FAILED: Status = Status(999);

impl Driver {
	fn call(&mut self, name: &'static str) -> Status {
		self.calls.push(name);
		match self.fail.iter().position(|call| *call == name) {
			Some(index) => {
				self.fail.remove(index);
				FAILED
			}
			None => OK,
		}
	}

	fn handle(&mut self) -> usize {
		self.handles += 1;
		self.handles
	}

	/// Whether `decoder` has a surface mapped, from decode surface `index` if given.
	fn maps(&self, decoder: CUvideodecoder, index: Option<c_int>) -> bool {
		self.mapped
			.values()
			.any(|(owner, from)| *owner == decoder.addr() && index.is_none_or(|index| index == *from))
	}

	/// Whether every object the driver handed out is gone.
	pub(super) fn is_empty(&self) -> bool {
		self.parsers.is_empty() && self.objects.is_empty() && self.mapped.is_empty()
	}
}

unsafe extern "C" fn create_video_parser(parser: *mut CUvideoparser, params: *mut CUVIDPARSERPARAMS) -> Status {
	driver(|driver| {
		let status = driver.call("create_parser");
		if status == OK {
			let handle = driver.handle();
			// SAFETY: the decoder passes valid pointers.
			unsafe {
				driver.parsers.insert(handle, params.read());
				*parser = std::ptr::without_provenance_mut(handle);
			}
		}
		status
	})
}

unsafe extern "C" fn destroy_video_parser(parser: CUvideoparser) -> Status {
	driver(|driver| {
		driver.parsers.remove(&parser.addr()).expect("no such parser");
		driver.call("destroy_parser")
	})
}

unsafe extern "C" fn parse_video_data(parser: CUvideoparser, packet: *mut CUVIDSOURCEDATAPACKET) -> Status {
	// SAFETY: the decoder passes a valid packet, whose payload is readable.
	let end = unsafe {
		let packet = &*packet;
		if packet.payload_size != 0 {
			let payload = std::slice::from_raw_parts(packet.payload, packet.payload_size as usize);
			std::hint::black_box(payload.to_vec());
		}
		packet.flags & ulong(CUvideopacketflags::CUVID_PKT_ENDOFSTREAM.0) != 0
	};
	let (status, params, events) = driver(|driver| {
		let status = driver.call(if end { "end" } else { "parse" });
		let events = driver.packets.pop_front().unwrap_or_default();
		// SAFETY: a plain C struct, without anything to drop.
		let params = unsafe { std::ptr::from_ref(&driver.parsers[&parser.addr()]).read() };
		(status, params, events)
	});
	if status != OK {
		return status;
	}
	for event in events {
		// SAFETY: the callbacks came with this user pointer, whose state nothing else uses during
		// this call, and take the structs a real parser would pass.
		let answer = unsafe {
			match event {
				Event::Sequence(format) => {
					let mut format = format.raw();
					format.format.codec = params.CodecType;
					if params.CodecType != cudaVideoCodec::cudaVideoCodec_AV1 {
						// Only AV1 uses the header data, so a long one must not refuse another codec.
						format.format.seqhdr_data_length = 4096;
					}
					let answer = params.pfnSequenceCallback.unwrap()(params.pUserData, (&raw mut format).cast());
					driver(|driver| driver.surfaces = answer);
					answer
				}
				Event::Decode {
					index,
					luma,
					second_field,
				} => {
					let mut picture = CUVIDPICPARAMS {
						CurrPicIdx: index,
						second_field: second_field.into(),
						// The mock's bitstream is the picture's luma.
						nBitstreamDataLen: luma.into(),
						..Default::default()
					};
					params.pfnDecodePicture.unwrap()(params.pUserData, &mut picture)
				}
				Event::Display(index) => {
					let mut info = CUVIDPARSERDISPINFO {
						picture_index: index,
						progressive_frame: 1,
						..Default::default()
					};
					params.pfnDisplayPicture.unwrap()(params.pUserData, &mut info)
				}
				Event::End => params.pfnDisplayPicture.unwrap()(params.pUserData, std::ptr::null_mut()),
			}
		};
		if answer == 0 {
			return FAILED;
		}
	}
	OK
}

impl Format {
	fn raw(self) -> CUVIDEOFORMATEX {
		let mut format = CUVIDEOFORMAT {
			codec: cudaVideoCodec::cudaVideoCodec_H264,
			progressive_sequence: self.progressive.into(),
			bit_depth_luma_minus8: self.bit_depth - 8,
			bit_depth_chroma_minus8: self.bit_depth - 8,
			min_num_decode_surfaces: self.surfaces,
			coded_width: self.coded.width,
			coded_height: self.coded.height,
			chroma_format: self.chroma,
			..Default::default()
		};
		[
			format.display_area.left,
			format.display_area.top,
			format.display_area.right,
			format.display_area.bottom,
		] = self.crop;
		let mut raw = CUVIDEOFORMATEX::default();
		if let Some(max) = self.max {
			format.codec = cudaVideoCodec::cudaVideoCodec_AV1;
			format.seqhdr_data_length = 1024;
			raw.__bindgen_anon_1.av1 = CUVIDAV1SEQHDR {
				max_width: max.width,
				max_height: max.height,
				reserved: [0; 1016],
			};
		}
		raw.format = format;
		raw
	}
}

/// An RTX 3070 Ti's H.264 limits, for every codec.
unsafe extern "C" fn get_decoder_caps(caps: *mut CUVIDDECODECAPS) -> Status {
	// SAFETY: the decoder passes a valid struct.
	let caps = unsafe { &mut *caps };
	caps.bIsSupported = 1;
	caps.nOutputFormatMask = 1;
	(caps.nMinWidth, caps.nMinHeight) = (48, 16);
	(caps.nMaxWidth, caps.nMaxHeight, caps.nMaxMBCount) = (4096, 4096, 65536);
	driver(|driver| driver.queries += 1);
	OK
}

unsafe extern "C" fn create_decoder(decoder: *mut CUvideodecoder, info: *mut CUVIDDECODECREATEINFO) -> Status {
	driver(|driver| {
		let status = driver.call("create");
		if status == OK {
			let handle = driver.handle();
			// SAFETY: the decoder passes valid pointers.
			unsafe {
				driver.created.push(*info);
				*decoder = std::ptr::without_provenance_mut(handle);
			}
			let info = driver.created.last().unwrap();
			#[cfg_attr(windows, expect(clippy::unnecessary_cast, reason = "`c_ulong` is `u32` on Windows"))]
			let target = Size::new(info.ulTargetWidth as u32, info.ulTargetHeight as u32);
			driver.objects.insert(handle, Object::new(target));
			driver.peak.0 = driver.peak.0.max(driver.objects.len());
		}
		status
	})
}

unsafe extern "C" fn reconfigure_decoder(decoder: CUvideodecoder, info: *mut CUVIDRECONFIGUREDECODERINFO) -> Status {
	driver(|driver| {
		assert!(
			!driver.maps(decoder, None),
			"reconfigured a decoder with a surface mapped"
		);
		let status = driver.call("reconfigure");
		if !driver.device.as_ref().unwrap().is_current() {
			return FAILED;
		}
		if status == OK {
			// SAFETY: the decoder passes a valid struct.
			let info = unsafe { *info };
			driver.reconfigured.push(info);
			// Nothing decoded before survives.
			*driver.objects.get_mut(&decoder.addr()).expect("no such decoder") =
				Object::new(Size::new(info.ulTargetWidth, info.ulTargetHeight));
		}
		status
	})
}

unsafe extern "C" fn destroy_decoder(decoder: CUvideodecoder) -> Status {
	driver(|driver| {
		assert!(!driver.maps(decoder, None), "destroyed a decoder with a surface mapped");
		driver.objects.remove(&decoder.addr()).expect("no such decoder");
		driver.call("destroy")
	})
}

unsafe extern "C" fn decode_picture(decoder: CUvideodecoder, params: *mut CUVIDPICPARAMS) -> Status {
	driver(|driver| {
		let status = driver.call("decode");
		if status == OK {
			// SAFETY: the decoder passes the parser's parameters through.
			let (index, luma) = unsafe { ((*params).CurrPicIdx, (*params).nBitstreamDataLen) };
			assert!(
				!driver.maps(decoder, Some(index)),
				"decoded into a surface still being copied out"
			);
			let object = driver.objects.get_mut(&decoder.addr()).expect("no such decoder");
			object.surfaces.insert(index, luma as u8);
		}
		status
	})
}

unsafe extern "C" fn map_video_frame(
	decoder: CUvideodecoder,
	index: c_int,
	address: *mut c_ulonglong,
	pitch: *mut c_uint,
	params: *mut CUVIDPROCPARAMS,
) -> Status {
	driver(|driver| {
		let status = driver.call("map");
		let object = &driver.objects[&decoder.addr()];
		// A picture an earlier decoder decoded, or this one before it was reconfigured, is gone.
		let Some(&luma) = object.surfaces.get(&index).filter(|_| status == OK) else {
			return FAILED;
		};
		let (stride, height) = (object.target.width as usize + 32, object.target.height as usize);
		let nv12 = [vec![luma; stride * height], vec![!luma; stride * height / 2]].concat();
		let mapped = driver.device.as_ref().unwrap().hold(nv12);
		// SAFETY: the decoder passes valid pointers.
		unsafe {
			driver.processed.push(params.read());
			*address = mapped;
			*pitch = driver.bad_pitch.take().unwrap_or(stride as c_uint);
		}
		driver.mapped.insert(mapped, (decoder.addr(), index));
		driver.peak.1 = driver.peak.1.max(driver.mapped.len());
		OK
	})
}

unsafe extern "C" fn unmap_video_frame(decoder: CUvideodecoder, address: c_ulonglong) -> Status {
	driver(|driver| {
		let status = driver.call("unmap");
		if status != OK {
			return status;
		}
		driver.device.as_ref().unwrap().release(address);
		let mapped = driver.mapped.remove(&address);
		assert!(matches!(mapped, Some((owner, _)) if owner == decoder.addr()));
		OK
	})
}

pub(super) static API: Api = Api {
	create_video_parser,
	parse_video_data,
	destroy_video_parser,
	get_decoder_caps,
	create_decoder,
	reconfigure_decoder,
	destroy_decoder,
	decode_picture,
	map_video_frame,
	unmap_video_frame,
};

/// How a decoder deinterlaces.
pub(super) const WEAVE: cudaVideoDeinterlaceMode = cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Weave;
pub(super) const BOB: cudaVideoDeinterlaceMode = cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Bob;

/// Panic in the device's next copy.
pub(super) fn panic_in_copy(device: &Mock) {
	lock(&device.memory).panic = true;
}
