use super::*;

#[test]
fn time_abi_words() {
	for seconds in [
		i64::MIN,
		i64::from(i32::MIN) - 1,
		i64::from(i32::MIN),
		-1,
		0,
		1,
		i64::from(i32::MAX),
		1 << 31,
		i64::MAX,
	] {
		for nanos in [0, 1, 999_999_999, u32::MAX - 1] {
			let wide = Timestamp::read(|out| unsafe {
				out.write(Buffer {
					first: seconds,
					nanos,
					high: MaybeUninit::uninit(),
				})
			});
			assert_eq!((wide.tv_sec, wide.tv_nsec), (seconds, nanos));
			let seconds = seconds as i32;
			let narrow = Timestamp::read(|out| unsafe { out.cast::<[u32; 2]>().write([seconds as u32, nanos]) });
			assert_eq!((narrow.tv_sec, narrow.tv_nsec), (i64::from(seconds), nanos));
			for big in [false, true] {
				let (lo, hi) = if big {
					(nanos, seconds as u32)
				} else {
					(seconds as u32, nanos)
				};
				let first = i64::from(hi) << 32 | i64::from(lo);
				assert_eq!(
					crate::api::timestamp(first, u32::MAX, big),
					(narrow.tv_sec, narrow.tv_nsec)
				);
			}
		}
	}
}
