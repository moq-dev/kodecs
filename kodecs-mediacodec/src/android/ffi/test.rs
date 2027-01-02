use super::*;

#[test]
fn buffer_lengths_fit_a_byte_slice() {
	let max = isize::MAX as usize;
	check_buffer_len(max).unwrap();
	assert!(matches!(check_buffer_len(max + 1), Err(Error::Codec(_))));
}

#[test]
fn only_an_image_with_a_context_records_an_arrival() {
	let arrivals = Arrivals::default();
	// SAFETY: the listener accepts a null context or a live, shared Arrivals.
	// It never uses the reader.
	unsafe {
		on_image(ptr::null_mut(), ptr::null_mut());
		on_image(ptr::from_ref(&arrivals).cast_mut().cast(), ptr::null_mut());
	}
	assert_eq!(*arrivals.count.lock().unwrap(), 1);
}
