use super::*;
use crate::{
	Config, FrameRate, Profile, RateControl,
	policy::{Interlace, crop},
};
use std::{
	cell::Cell,
	num::NonZeroU32,
	panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
	rc::Rc,
	time::{Duration, Instant},
};
use windows::Win32::{
	Foundation::{E_FAIL, HMODULE, S_OK},
	Graphics::{
		Direct3D::D3D_DRIVER_TYPE_WARP,
		Direct3D11::{
			D3D11_MAP, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11CreateDevice,
			ID3D11DeviceContext, ID3D11DeviceContext_Vtbl,
		},
		Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
	},
	Media::MediaFoundation::{
		IMF2DBuffer, MF_MT_MINIMUM_DISPLAY_APERTURE, MFCreate2DMediaBuffer, MFT_CATEGORY_VIDEO_ENCODER,
		MFT_ENUM_FLAG_HARDWARE, MFVideoArea, MFVideoFormat_NV12,
	},
	System::Com::CoTaskMemAlloc,
};
use windows::core::HRESULT;

/// A decoder that falls back to software returns pictures in system memory.
/// Real streams reach this only on a GPU that cannot decode them.
#[test]
#[ignore = "requires Media Foundation hardware MFT"]
fn software_pictures_reach_a_texture() {
	let _com = Com::new().unwrap();
	let coded: Vec<u8> = (0..64 * 48 * 3 / 2).map(|at: u32| (at * 7 % 251) as u8).collect();
	let buffer = memory(coded.len(), [&coded[..]]).unwrap();
	let sample = sample(&buffer, 0, 1, false).unwrap();
	let crop = crop((64, 48), Some((2, 4, 60, 40))).unwrap();
	let texture = Texture::copy_from(&d3d11::device().unwrap(), &sample, crop, None).unwrap();
	assert_eq!(texture.to_nv12().unwrap(), crop.pack(&coded, 64).unwrap());
}

/// No known MFT names a single-field mode, so refuse one the way `negotiate` would.
#[test]
#[ignore = "requires Media Foundation hardware MFT"]
fn a_refused_field_ends_the_session() {
	let mut decoder = Decoder::open(Codec::H264).unwrap();
	let refused = decoder.run(|_| Interlace::new(Some(5)));
	assert!(matches!(refused, Err(Error::Unsupported(_))));
	assert!(matches!(decoder.decode(&[0, 0, 1, 9], 0), Err(Error::Ended)));
	assert!(matches!(decoder.flush(), Err(Error::Ended)));
}

/// A context that passes `Map` and `Unmap` no further than a count of the maps
/// left open. Drivers need not refuse a second map, so only the calls show a leak.
#[repr(C)]
struct Maps {
	vtable: *const ID3D11DeviceContext_Vtbl,
	refuse: Cell<bool>,
	open: Cell<i32>,
}

impl Maps {
	unsafe extern "system" fn map(
		this: *mut c_void,
		_: *mut c_void,
		_: u32,
		_: D3D11_MAP,
		_: u32,
		_: *mut D3D11_MAPPED_SUBRESOURCE,
	) -> HRESULT {
		// SAFETY: `this` is the live `Maps` the test called through.
		let maps = unsafe { &*this.cast::<Self>() };
		if maps.refuse.get() {
			return E_FAIL;
		}
		maps.open.set(maps.open.get() + 1);
		S_OK
	}

	unsafe extern "system" fn unmap(this: *mut c_void, _: *mut c_void, _: u32) {
		// SAFETY: as in `map`.
		let maps = unsafe { &*this.cast::<Self>() };
		maps.open.set(maps.open.get() - 1);
	}
}

#[test]
fn every_map_is_unmapped_once() {
	let (mut device, mut context) = (None, None);
	// SAFETY: the out pointers live through the call.
	unsafe {
		D3D11CreateDevice(
			None,
			D3D_DRIVER_TYPE_WARP,
			HMODULE::default(),
			Default::default(),
			None,
			D3D11_SDK_VERSION,
			Some(&mut device),
			None,
			Some(&mut context),
		)
	}
	.unwrap();
	let size = NonZeroU32::new(64).unwrap();
	let texture = d3d11::staging(&device.unwrap(), size, size).unwrap();
	let context = context.unwrap();
	// SAFETY: a vtable is plain function pointers.
	let mut vtable = unsafe { ptr::read(Interface::vtable(&context)) };
	(vtable.Map, vtable.Unmap) = (Maps::map, Maps::unmap);
	let maps = Maps {
		vtable: &vtable,
		refuse: Cell::new(false),
		open: Cell::new(0),
	};
	let raw = (&raw const maps).cast_mut().cast::<c_void>();
	// SAFETY: `maps` starts with a vtable pointer, as every COM object does, and
	// outlives this borrow, through which only `Map` and `Unmap` are called.
	let context = unsafe { ID3D11DeviceContext::from_raw_borrowed(&raw) }.unwrap();

	let mapped = d3d11::Mapped::new(context, &texture).unwrap();
	assert_eq!(maps.open.get(), 1);
	drop(mapped);
	assert_eq!(maps.open.get(), 0);

	let panicked = catch_unwind(AssertUnwindSafe(|| {
		let _mapped = d3d11::Mapped::new(context, &texture).unwrap();
		assert_eq!(maps.open.get(), 1);
		resume_unwind(Box::new("while mapped"));
	}));
	assert_eq!(panicked.unwrap_err().downcast_ref(), Some(&"while mapped"));
	assert_eq!(maps.open.get(), 0);

	maps.refuse.set(true);
	assert!(d3d11::Mapped::new(context, &texture).is_err());
	assert_eq!(maps.open.get(), 0, "unmapped a texture that never mapped");
}

#[test]
fn memory_holds_exactly_its_parts() {
	let _com = Com::new().unwrap();
	let buffer = memory(5, [&[1, 2][..], &[], &[3, 4, 5]]).unwrap();
	assert_eq!(Lock::new(&buffer).unwrap().read(), [1, 2, 3, 4, 5]);
	for len in [4, 6] {
		assert!(matches!(memory(len, [&[1, 2, 3, 4, 5][..]]), Err(Error::Invalid(_))));
	}
}

#[test]
fn com_arrays_are_taken_or_refused_whole() {
	// SAFETY: each array is a task allocation that `take_array` frees. It holds
	// `count` values, except the last, which is refused before anything reads it.
	unsafe {
		assert_eq!(take_array(ptr::null_mut::<u8>(), 3), Ok(Vec::new()));

		let value = Rc::new(());
		let values = CoTaskMemAlloc(3 * size_of::<Rc<()>>()).cast::<Rc<()>>();
		assert!(!values.is_null());
		for index in 0..3 {
			values.add(index).write(value.clone());
		}
		let taken = take_array(values, 3).unwrap();
		assert_eq!((taken.len(), Rc::strong_count(&value)), (3, 4));
		drop(taken);
		assert_eq!(Rc::strong_count(&value), 1);

		// Eight of these are one byte past `isize::MAX`.
		type Huge = [u8; isize::MAX as usize / 8 + 1];
		let values = CoTaskMemAlloc(1).cast::<Huge>();
		assert!(!values.is_null());
		assert!(matches!(take_array(values, 8), Err(Error::Driver(_))));
	}
}

/// Holds only while `Com` is not `Send`: otherwise both impls apply and inference fails.
#[test]
fn com_stays_on_its_thread() {
	trait Ambiguous<A> {
		fn check() {}
	}
	impl<T: ?Sized> Ambiguous<()> for T {}
	impl<T: ?Sized + Send> Ambiguous<u8> for T {}
	<Com as Ambiguous<_>>::check();
}

/// A 64x48 picture with `stride` bytes per row and padding no pixel holds.
fn padded(stride: usize) -> Vec<u8> {
	let mut picture = vec![255; stride * 72];
	for (row, bytes) in picture.chunks_exact_mut(stride).enumerate() {
		for (column, byte) in bytes[..64].iter_mut().enumerate() {
			*byte = ((row * 64 + column) * 7 % 251) as u8;
		}
	}
	picture
}

#[test]
fn system_pictures_may_be_padded_or_split() {
	let _com = Com::new().unwrap();
	let crop = crop((64, 48), Some((2, 4, 60, 40))).unwrap();
	let expected = crop.pack(&padded(64), 64).unwrap();
	for stride in [64, 80] {
		let picture = padded(stride);
		// Whole, one buffer per plane, and a cut inside a row.
		for cuts in [&[][..], &[stride * 48], &[7, stride * 50 + 9]] {
			let mut parts = Vec::new();
			let mut rest = &picture[..];
			for (cut, before) in cuts.iter().zip([0].iter().chain(cuts)) {
				let (part, tail) = rest.split_at(cut - before);
				parts.push(part);
				rest = tail;
			}
			parts.push(rest);
			let buffers = parts.iter().map(|&part| memory(part.len(), [part]).unwrap());
			let mut sample = None;
			for buffer in buffers {
				match &sample {
					None => sample = Some(super::sample(&buffer, 0, 1, false).unwrap()),
					// SAFETY: the sample is live and takes its own reference to the buffer.
					Some(sample) => unsafe { sample.AddBuffer(&buffer) }.unwrap(),
				}
			}
			let sample = sample.unwrap();
			let picture = d3d11::system_picture(&sample, crop, Some(stride as u32));
			assert_eq!(picture.as_deref(), Ok(&expected[..]), "stride {stride}, cuts {cuts:?}");
			assert!(d3d11::system_picture(&sample, crop, Some(96)).is_err());
		}
	}
}

/// A 2D buffer pads rows as it likes, whatever stride the media type gives.
#[test]
fn system_pictures_in_2d_buffers_lose_their_padding() {
	let _com = Com::new().unwrap();
	let crop = crop((66, 48), Some((2, 4, 62, 40))).unwrap();
	let coded: Vec<u8> = (0..66 * 72).map(|at: u32| (at * 7 % 251) as u8).collect();
	// SAFETY: takes no pointers.
	let buffer = unsafe { MFCreate2DMediaBuffer(66, 48, MFVideoFormat_NV12.data1, false) }.unwrap();
	// SAFETY: the buffer is live, and copies `coded` in.
	unsafe { buffer.cast::<IMF2DBuffer>().unwrap().ContiguousCopyFrom(&coded) }.unwrap();
	let sample = sample(&buffer, 0, 1, false).unwrap();
	assert_eq!(d3d11::system_picture(&sample, crop, Some(128)), crop.pack(&coded, 66));
}

#[test]
fn decoder_textures_must_hold_the_picture() {
	let good = D3D11_TEXTURE2D_DESC {
		Width: 64,
		Height: 48,
		MipLevels: 1,
		ArraySize: 4,
		Format: DXGI_FORMAT_NV12,
		SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
		..Default::default()
	};
	let check = |edit: fn(&mut D3D11_TEXTURE2D_DESC)| {
		let mut desc = good;
		edit(&mut desc);
		d3d11::check_source(&desc, 3, 64, 48)
	};
	assert_eq!(check(|_| {}), Ok(()));
	assert!(check(|desc| desc.ArraySize = 3).is_err());
	assert!(check(|desc| desc.MipLevels = 2).is_err());
	assert!(check(|desc| desc.SampleDesc.Count = 4).is_err());
	assert!(check(|desc| desc.Width = 62).is_err());
	assert!(check(|desc| desc.Height = 46).is_err());
	assert!(check(|desc| desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM).is_err());
}

#[test]
fn only_a_missing_aperture_is_ignored() {
	let _com = Com::new().unwrap();
	let media = media_type(&MFVideoFormat_NV12, 64, 48).unwrap();
	assert_eq!(decode::aperture(&media), Ok(None));
	let mut area = MFVideoArea::default();
	(area.OffsetX.value, area.OffsetY.value) = (2, 4);
	(area.Area.cx, area.Area.cy) = (60, 40);
	let size = size_of::<MFVideoArea>();
	// SAFETY: `MFVideoArea` is plain integers without padding.
	let bytes = unsafe { std::slice::from_raw_parts((&raw const area).cast::<u8>(), size) };
	let set = |blob: &[u8]| {
		// SAFETY: the media type is live and copies the blob.
		unsafe { media.SetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, blob) }.unwrap();
		decode::aperture(&media)
	};
	assert_eq!(set(bytes), Ok(Some((2, 4, 60, 40))));
	assert!(matches!(set(&bytes[..size - 4]), Err(Error::Driver(_))), "too short");
	assert!(
		matches!(set(&[bytes, &[0; 4]].concat()), Err(Error::Windows { .. })),
		"too long"
	);
	// SAFETY: the media type is live.
	unsafe { media.SetUINT32(&MF_MT_MINIMUM_DISPLAY_APERTURE, 1) }.unwrap();
	assert!(
		matches!(decode::aperture(&media), Err(Error::Windows { .. })),
		"not a blob"
	);
}

mod stall {
	use super::*;
	use windows::Win32::Media::MediaFoundation::{IMFMediaEventQueue, METransformNeedInput, MFCreateEventQueue};
	use windows::core::GUID;

	const NEED_INPUT: u32 = METransformNeedInput.0 as u32;

	fn queue(queue: &IMFMediaEventQueue) {
		// SAFETY: the queue is live and copies the event type and status.
		unsafe { queue.QueueEventParamUnk(NEED_INPUT, &GUID::zeroed(), windows::Win32::Foundation::S_OK, None) }
			.unwrap();
	}

	struct Shared(IMFMediaEventQueue);
	// SAFETY: event queues are free-threaded, and every thread here joins the multithreaded apartment.
	unsafe impl Send for Shared {}

	#[test]
	fn waits_are_bounded() {
		let _com = Com::new().unwrap();
		// SAFETY: takes no pointers.
		let events = unsafe { MFCreateEventQueue() }.unwrap();
		assert!(events::poll(&events).unwrap().is_none());
		queue(&events);
		assert!(events::poll(&events).unwrap().is_some());
		queue(&events);
		events::wait(&events, Duration::ZERO).unwrap();

		// One that comes while waiting ends the wait.
		let shared = Shared(events.clone());
		let late = std::thread::spawn(move || {
			let shared = shared;
			let _com = Com::new().unwrap();
			std::thread::sleep(Duration::from_millis(250));
			queue(&shared.0);
		});
		let event = events::wait(&events, events::STALL).unwrap();
		// SAFETY: the event is live.
		assert_eq!(unsafe { event.GetType() }.unwrap(), NEED_INPUT);
		late.join().unwrap();

		let start = Instant::now();
		let silent = events::wait(&events, Duration::from_millis(300));
		assert_eq!(silent.err(), Some(Error::Driver("the encoder stopped responding")));
		assert!(start.elapsed() >= Duration::from_millis(300));
		assert!(events::poll(&events).is_err(), "the request is still pending");
		// SAFETY: the queue is live. This also completes the pending request.
		unsafe { events.Shutdown() }.unwrap();
		assert!(events::wait(&events, events::STALL).is_err());
	}
}

/// The type each hardware encoder offers has to survive the config set over it.
#[test]
#[ignore = "requires Media Foundation hardware MFT"]
fn an_offered_output_type_is_accepted() {
	let _com = Com::new().unwrap();
	let nz = |value| NonZeroU32::new(value).unwrap();
	let rate = FrameRate {
		numerator: nz(30),
		denominator: nz(1),
	};
	for profile in [Profile::H264High, Profile::H265Main] {
		let config = Config::new(profile, nz(640), nz(480), rate, RateControl::Capped(nz(1_000_000)));
		let listed = Mft::list(
			MFT_CATEGORY_VIDEO_ENCODER,
			MFT_ENUM_FLAG_HARDWARE,
			MFVideoFormat_NV12,
			subtype(profile.codec()),
		)
		.unwrap();
		assert!(!listed.is_empty(), "no {profile:?} encoder");
		for activate in &listed {
			let mft = Mft::new(activate).unwrap();
			let vendor = mft.vendor();
			eprintln!("{vendor:?} {profile:?}");
			// SAFETY: the MFT is live.
			unsafe {
				mft.GetAttributes()
					.unwrap()
					.SetUINT32(&windows::Win32::Media::MediaFoundation::MF_TRANSFORM_ASYNC_UNLOCK, 1)
					.unwrap();
			}
			encode::renegotiate(&mft, &config).unwrap_or_else(|error| panic!("{vendor:?} {profile:?}: {error}"));
		}
	}
}
