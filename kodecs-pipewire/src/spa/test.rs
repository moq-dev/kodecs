//! The layouts and calls the safe wrappers rest on.

use super::{slice_len, spa_interface_call_method, sys};
use std::mem::offset_of;

const _: () = {
	let ptr = size_of::<usize>();
	assert!(size_of::<sys::spa_pod>() == 8 && offset_of!(sys::spa_pod, type_) == 4);
	assert!(size_of::<sys::spa_chunk>() == 16 && offset_of!(sys::spa_chunk, flags) == 12);
	assert!(size_of::<sys::spa_data>() == 24 + 2 * ptr && offset_of!(sys::spa_data, chunk) == 24 + ptr);
	assert!(size_of::<sys::spa_buffer>() == 8 + 2 * ptr && offset_of!(sys::spa_buffer, datas) == 8 + ptr);
	assert!(size_of::<sys::spa_meta>() == 8 + ptr && offset_of!(sys::spa_meta, data) == 8);
	assert!(size_of::<sys::spa_interface>() == 4 * ptr && offset_of!(sys::spa_interface, cb) == 2 * ptr);
	assert!(size_of::<sys::spa_audio_info_raw>() == 272 && offset_of!(sys::spa_audio_info_raw, position) == 16);
	assert!(offset_of!(sys::spa_video_info_raw, color_primaries) == 80);
	assert!(size_of::<sys::spa_video_info_raw>() == 84usize.next_multiple_of(align_of::<u64>()));
};

#[test]
fn interface_uses_callback_data() {
	#[repr(C)]
	struct Methods {
		version: u32,
		sync: Option<unsafe extern "C" fn(*mut std::ffi::c_void, i32) -> i32>,
	}
	unsafe extern "C" fn sync(data: *mut std::ffi::c_void, seq: i32) -> i32 {
		unsafe { *data.cast::<i32>() + seq }
	}
	let methods = Methods {
		version: 0,
		sync: Some(sync),
	};
	let mut n = 39;
	let iface = sys::spa_interface {
		type_: std::ptr::null(),
		version: 0,
		cb: sys::spa_callbacks {
			funcs: std::ptr::from_ref(&methods).cast(),
			data: std::ptr::from_mut(&mut n).cast(),
		},
	};
	let ptr = std::ptr::from_ref(&iface);
	assert_eq!(unsafe { spa_interface_call_method!(ptr, Methods, sync, 3) }, 42);
	assert_eq!(
		unsafe { spa_interface_call_method!(ptr, Methods, version = 1, sync, 3) },
		None
	);
}

#[test]
fn slices_span_at_most_isize_max_bytes() {
	// A sixteenth of the address space, so small counts reach both limits at any pointer width.
	type Huge = [u8; 1 << (usize::BITS - 4)];
	assert_eq!(slice_len::<Huge>(0), Some(0));
	assert_eq!(slice_len::<Huge>(7), Some(7));
	// Past `isize::MAX`, then past `usize::MAX`.
	assert_eq!(slice_len::<Huge>(8), None);
	assert_eq!(slice_len::<Huge>(16), None);

	assert_eq!(slice_len::<u8>(i32::MAX as u32), Some(i32::MAX as usize));
	assert_eq!(
		slice_len::<u8>(1 << 31).is_some(),
		isize::try_from(1u32 << 31).is_ok(),
		"a plane over 2 GiB fits only a 64-bit slice"
	);
}
