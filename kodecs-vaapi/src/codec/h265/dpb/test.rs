use super::*;

fn store(dpb: &mut Dpb<i32>, poc: i32, output: bool) {
	let mut pic = PictureData::default();
	pic.pic_order_cnt_val = poc;
	pic.pic_output_flag = output;
	dpb.store_picture(Rc::new(RefCell::new(pic)), poc).unwrap();
}

/// C.5.2.3: POC 6 does not advance 4's latency. Only 2 and 3 precede 4 in output
/// order, so 4 reaches SpsMaxLatencyPictures (2 + 1 - 1) just as 3 arrives.
#[test]
fn latency_bumps_in_output_order() {
	let mut sps = crate::codec::h265::test_sets().0;
	sps.max_dec_pic_buffering_minus1[0] = 3;
	sps.max_num_reorder_pics[0] = 2;
	sps.max_latency_increase_plus1[0] = 1;
	let mut dpb = Dpb::default();
	dpb.set_max_num_pics(4);

	let mut output = Vec::new();
	for poc in [0, 4, 2, 6, 3] {
		dpb.mark_all_as_unused_for_ref();
		dpb.remove_unused();
		assert!(!dpb.needs_bumping(&sps));
		store(&mut dpb, poc, true);
		while dpb.needs_additional_bumping(&sps) {
			output.push(dpb.bump(false).unwrap().1);
		}
		if poc == 6 {
			assert_eq!(output, [0, 2]);
		}
	}
	// The reorder limit alone would leave both 4 and 6 waiting.
	assert_eq!(output, [0, 2, 3, 4]);
	output.extend(dpb.drain().into_iter().map(|entry| entry.1));
	assert_eq!(output, [0, 2, 3, 4, 6]);
}

#[test]
fn latency_ignores_hidden_pictures() {
	let mut dpb = Dpb::default();
	dpb.set_max_num_pics(4);
	store(&mut dpb, 4, true);
	store(&mut dpb, 3, false);
	store(&mut dpb, 2, true);
	store(&mut dpb, 1, false);
	let counts: Vec<_> = dpb.pictures().map(|pic| pic.pic_latency_cnt).collect();
	assert_eq!(counts, [1, 0, 0, 0]);
	assert_eq!(dpb.drain().into_iter().map(|entry| entry.1).collect::<Vec<_>>(), [2, 4]);
}
