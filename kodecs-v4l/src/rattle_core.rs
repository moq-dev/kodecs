use super::rattle::{self, SlotOperation};

const NV12: u32 = u32::from_le_bytes(*b"NV12");
const NM12: u32 = u32::from_le_bytes(*b"NM12");
const YU12: u32 = u32::from_le_bytes(*b"YU12");

#[test]
fn rattle_core_layout_matches_independent_oracle() {
	for width in 2..=64u32 {
		for height in (2..=64u32).step_by(2) {
			for stride in (width..=width + 8).filter(|stride| stride % 2 == 0) {
				let left = width / 4 * 2;
				let top = height / 4 * 2;
				let visible = [left, top, width - left, height - top];
				let got = rattle::layout(NV12, width, height, 1, [stride, 0, 0], [0; 3], visible).unwrap();
				let y = [
					0,
					usize::try_from(u64::from(top) * u64::from(stride) + u64::from(left)).unwrap(),
					usize::try_from(stride).unwrap(),
				];
				let u = [
					0,
					usize::try_from(
						u64::from(stride) * u64::from(height)
							+ u64::from(top / 2) * u64::from(stride)
							+ u64::from(left),
					)
					.unwrap(),
					usize::try_from(stride).unwrap(),
				];
				assert_eq!((got.0, got.1, got.2, got.3), (y, u, [0; 3], false));

				let yu12 = rattle::layout(YU12, width, height, 1, [stride, 0, 0], [0; 3], visible).unwrap();
				let chroma = u64::from(stride).div_ceil(2);
				let chroma_start = u64::from(stride) * u64::from(height);
				let u_offset = chroma_start + u64::from(top / 2) * chroma + u64::from(left / 2);
				let v_offset = chroma_start
					+ chroma * u64::from(height).div_ceil(2)
					+ u64::from(top / 2) * chroma
					+ u64::from(left / 2);
				assert_eq!(yu12.0, y);
				assert_eq!(
					yu12.1,
					[0, usize::try_from(u_offset).unwrap(), usize::try_from(chroma).unwrap()]
				);
				assert_eq!(
					yu12.2,
					[0, usize::try_from(v_offset).unwrap(), usize::try_from(chroma).unwrap()]
				);
				assert!(yu12.3);
			}
		}
	}

	for (fourcc, planes, strides) in [(NM12, 2, [32, 34, 0]), (NM12, 2, [33, 36, 0])] {
		let got = rattle::layout(fourcc, 33, 20, planes, strides, [0; 3], [2, 4, 24, 12]).unwrap();
		let y_stride = strides[0].max(33) as usize;
		assert_eq!(got.0, [0, 4 * y_stride + 2, y_stride]);
		assert_eq!(got.1, [1, 2 * strides[1] as usize + 2, strides[1] as usize]);
		assert!(!got.3);
	}
}

#[test]
fn rattle_core_rejects_overflow_edges() {
	// The first UV row starts inside the plane but its end exceeds u64::MAX.
	assert!(matches!(
		crate::api::layout(NV12.into(), 4, 1, 1, u64::MAX - 1, 0, 0, u64::MAX, 0, 0, 0, 0, 4, 1),
		Err(crate::api::Error::InvalidData)
	));
	assert!(rattle::layout(
		NV12,
		u32::MAX,
		u32::MAX,
		1,
		[u32::MAX, 0, 0],
		[0; 3],
		[u32::MAX - 1, u32::MAX - 1, 1, 1]
	)
	.is_err());
	assert!(rattle::layout(NV12, 16, 16, 1, [17, 0, 0], [0; 3], [0, 0, 16, 16]).is_err());
	assert!(rattle::layout(NV12, 16, 16, 1, [16, 0, 0], [0; 3], [1, 0, 16, 16]).is_err());
}

#[test]
fn rattle_core_scalar_helpers_match_oracles() {
	for used in 0..=256u32 {
		for length in 0..=256u32 {
			assert_eq!(rattle::valid_payload(used, length), used <= length);
		}
	}
	for planes in 1..=8 {
		for used in 1..=8u32 {
			let mut values = [0; 8];
			let mut lengths = [0; 8];
			for index in 0..planes as usize {
				values[index] = used;
				lengths[index] = used + 1;
			}
			assert!(rattle::valid_used(planes, values, lengths));
			values[(planes - 1) as usize] = 0;
			assert!(!rattle::valid_used(planes, values, lengths));
		}
	}
	assert_eq!(rattle::device_capabilities(0x8000_1234, 0x55), 0x55);
	assert_eq!(rattle::device_capabilities(0x1234, 0x55), 0x1234);
	assert_eq!(rattle::frame_size_kind(1), Some(true));
	assert_eq!(rattle::frame_size_kind(2), Some(false));
	assert_eq!(rattle::frame_size_kind(3), Some(false));
	assert_eq!(rattle::frame_size_kind(4), None);
}

#[test]
fn rattle_core_packed_policy_matches_rust_oracles() {
	for value in [0, 1, 0x12, 0x1234, u32::MAX] {
		let bytes = value.to_le_bytes();
		assert_eq!(rattle::fourcc_bytes(value), bytes);
		assert_eq!(rattle::fourcc_code(bytes), value);
	}
	assert_eq!(rattle::version_parts(0x1234_5678), (0x34, 0x56, 0x78));
	for kind in 0..=4 {
		assert_eq!(
			rattle::frame_interval_kind(kind),
			match kind {
				1 => Some(true),
				2 | 3 => Some(false),
				_ => None,
			}
		);
	}

	for kind in 0..=14 {
		assert_eq!(rattle::buffer_type_is_multiplanar(kind), matches!(kind, 9 | 10));
	}
	assert_eq!(rattle::queue_buffer_type(0), 10);
	assert_eq!(rattle::queue_buffer_type(1), 9);
	assert_eq!(rattle::selection_buffer_type(0), 2);
	assert_eq!(rattle::selection_buffer_type(1), 1);
	for interest in 0..=7 {
		let expected = (if interest & 1 != 0 { libc::POLLIN } else { 0 })
			| (if interest & 2 != 0 { libc::POLLOUT } else { 0 })
			| (if interest & 4 != 0 { libc::POLLPRI } else { 0 });
		assert_eq!(rattle::ready_to_poll(interest), expected);
		assert_eq!(crate::api::ready_from_poll(expected as u64) as u8, interest);
	}
	for index in 0..=3 {
		for held in [false, true] {
			let free = if !held && index < 3 { Some(false) } else { None };
			let queued = if !held && index < 3 { Some(true) } else { None };
			let dequeued = if held && index < 3 { Some(false) } else { None };
			let stopped = if index < 3 { Some(false) } else { None };
			assert_eq!(
				rattle::queue_slot_transition(index, 3, held, SlotOperation::Inspect),
				free
			);
			assert_eq!(
				rattle::queue_slot_transition(index, 3, held, SlotOperation::Queue),
				queued
			);
			assert_eq!(
				rattle::queue_slot_transition(index, 3, held, SlotOperation::Dequeue),
				dequeued
			);
			assert_eq!(
				rattle::queue_slot_transition(index, 3, held, SlotOperation::StreamOff),
				stopped
			);
		}
	}
	assert_eq!(rattle::payload_range(4, 10), (4, 10));
	assert_eq!(rattle::payload_range(11, 10), (10, 10));
	assert_eq!(rattle::rect_origin(-1), None);
	assert_eq!(rattle::rect_origin(7), Some(7));
	assert_eq!(rattle::plane_count(1), Some(1));
	assert_eq!(rattle::plane_count(8), Some(8));
	assert!(rattle::plane_count(0).is_none());
	assert!(rattle::plane_count(9).is_none());
	assert_eq!(rattle::dequeue_kind(false, false), 0);
	assert_eq!(rattle::dequeue_kind(true, false), 0);
	assert_eq!(rattle::dequeue_kind(true, true), 2);
	for revents in 0..=0x3f {
		for interest in 0..=7 {
			let expected = if revents & (libc::POLLHUP as u16 | libc::POLLNVAL as u16) != 0 {
				16
			} else {
				let ready = ((if revents & libc::POLLIN as u16 != 0 { 1 } else { 0 })
					| (if revents & libc::POLLOUT as u16 != 0 { 2 } else { 0 })
					| (if revents & libc::POLLPRI as u16 != 0 { 4 } else { 0 }))
					& interest;
				if revents == 0 || ready != 0 {
					ready
				} else {
					8
				}
			};
			assert_eq!(rattle::poll_decision(revents as i16, interest), expected);
		}
	}
}
