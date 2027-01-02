use super::super::property;
use super::*;
use crate::Range;

#[test]
#[ignore = "requires VideoToolbox hardware"]
fn rate_control() {
	for profile in [Profile::H264High, Profile::H265Main] {
		for drops in [FrameDrops::Allowed, FrameDrops::Never] {
			let n = |value| NonZeroU32::new(value).unwrap();
			let mut cfg = Config::new(profile, n(320), n(240), FrameRate::new(n(30), n(1)), n(800_000)).unwrap();
			cfg.rate.frame_drops = drops;
			cfg.rate.max_qp = Some(20);
			let mut encoder = Encoder::new(cfg).unwrap();
			assert_eq!(encoder.applied().rate.min_qp, Some(20));
			assert_eq!(encoder.applied().rate.max_qp, Some(20));
			let mut pixels = vec![128; 320 * 240 * 3 / 2];
			let mut seed = 1u32;
			let mut total = 0;
			for i in 0..30u64 {
				if i == 1 {
					encoder.set_bitrate(n(50_000)).unwrap();
				}
				for x in &mut pixels[..320 * 240] {
					seed ^= seed << 13;
					seed ^= seed >> 17;
					seed ^= seed << 5;
					*x = seed as u8;
				}
				let input = PixelBuffer::from_nv12(320, 240, Range::Video, &pixels).unwrap();
				encoder.submit(&input, i, false).unwrap();
				encoder.flush().unwrap();
				let frame = encoder.receive().unwrap();
				if drops == FrameDrops::Never {
					assert!(frame.is_some());
				}
				if let Some(frame) = frame {
					total += frame.payload.len();
				}
			}
			if drops == FrameDrops::Never {
				assert!(total * 8 > 50_000);
			}
			let number = |key| {
				property(&encoder.session.as_ref().unwrap().raw, key)
					.unwrap()
					.downcast_ref::<CFNumber>()
					.unwrap()
					.as_i32()
					.unwrap()
			};
			// SAFETY: these are process-lifetime keys for this live session.
			unsafe {
				assert_eq!(number(kVTCompressionPropertyKey_AverageBitRate), 50_000);
				for (key, expected) in [
					(kVTCompressionPropertyKey_RealTime, true),
					(kVTCompressionPropertyKey_AllowFrameReordering, false),
				] {
					assert_eq!(
						property(&encoder.session.as_ref().unwrap().raw, key)
							.unwrap()
							.downcast_ref::<CFBoolean>()
							.unwrap()
							.as_bool(),
						expected
					);
				}
				if drops == FrameDrops::Allowed {
					let limits = property(
						&encoder.session.as_ref().unwrap().raw,
						kVTCompressionPropertyKey_DataRateLimits,
					)
					.unwrap();
					assert_eq!(limits.downcast_ref::<CFArray>().unwrap().len(), 4);
				}
			}
			let min_key = CFString::from_static_str(MIN_QP);
			let max_key = CFString::from_static_str(MAX_QP);
			assert_eq!(number(&min_key), 20);
			assert_eq!(number(&max_key), 20);
		}
	}
}
