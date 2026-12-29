#![forbid(unsafe_code)]

use kodecs_rtsp::{Codec, Depacketizer, Description, Error, Frame, ParameterSet, SenderReport, Stream};
use proptest::prelude::*;
use std::num::NonZeroUsize;

const AVC: &str = "video H264/90000 packetization-mode=1";
const HEVC: &str = "video H265/90000";
const AAC: &str = "audio mpeg4-generic/48000/2 config=1190;mode=AAC-hbr;sizeLength=13;indexLength=3;indexDeltaLength=3";
const OPUS: &str = "audio opus/48000/2";

fn stream(format: &str) -> Stream {
	let (kind, rest) = format.split_once(' ').unwrap();
	let (name, fmtp) = rest.split_once(' ').unwrap_or((rest, ""));
	let sdp = format!("v=0\nm={kind} 0 RTP/AVP 96 97\na=rtpmap:96 {name}\na=fmtp:96 {fmtp}\n");
	Description::parse("rtsp://camera/live", sdp.as_bytes())
		.unwrap()
		.streams
		.remove(0)
}

fn receiver(format: &str) -> Depacketizer<u16> {
	let stream = stream(format);
	Depacketizer::new(&stream.track().unwrap(), NonZeroUsize::new(65535).unwrap()).unwrap()
}

fn packet(seq: u16, ts: u32, marker: bool, body: &[u8]) -> Vec<u8> {
	let mut rtp = vec![128, if marker { 224 } else { 96 }];
	rtp.extend_from_slice(&seq.to_be_bytes());
	rtp.extend_from_slice(&ts.to_be_bytes());
	rtp.extend_from_slice(&1u32.to_be_bytes());
	rtp.extend_from_slice(body);
	rtp
}

fn push(d: &mut Depacketizer<u16>, seq: u16, ts: u32, marker: bool, body: &[u8]) -> Vec<Frame<u16>> {
	d.rtp(seq, &packet(seq, ts, marker, body)).unwrap().frames
}

#[test]
fn interleaving_is_rejected_before_setup() {
	for fmt in [
		"video H264/90000 packetization-mode=2",
		"video H265/90000 sprop-max-don-diff=1",
		"video H265/90000 tx-mode=MRST",
		"audio mpeg4-generic/48000/2 config=1190;maxDisplacement=3",
		"audio mpeg4-generic/48000/2 config=1190;indexLength=0",
		"audio mpeg4-generic/44100/2 config=1190",
	] {
		let skipped = stream(fmt);
		assert_eq!(skipped.codec(), &Codec::Unsupported, "{fmt}");
		assert_eq!(skipped.track(), None, "{fmt}");
	}
}

#[test]
fn depacketizer_is_poisoned_after_rtp_or_rtcp_error() {
	let mut rtp = receiver(OPUS);
	assert_eq!(rtp.rtp(0, &packet(0, 0, true, &[3, 0])).unwrap_err(), Error::Payload);
	assert_eq!(rtp.rtp(0, &packet(1, 0, true, &[0xf8])).unwrap_err(), Error::State);
	assert_eq!(rtp.rtcp(&sr(0)).unwrap_err(), Error::State);

	let mut rtcp = receiver(OPUS);
	assert_eq!(rtcp.rtcp(&[]).unwrap_err(), Error::Rtcp);
	assert_eq!(rtcp.rtcp(&sr(0)).unwrap_err(), Error::State);
	assert_eq!(rtcp.rtp(0, &packet(1, 0, true, &[0xf8])).unwrap_err(), Error::State);
}

#[test]
fn rfc3550_header_extensions_padding_and_other_payload_types() {
	let mut d = receiver(OPUS);
	let mut full = packet(65534, u32::MAX, true, &[0; 4]);
	full[0] = 0xb1; // one CSRC, extension with one 32-bit word, padding
	full.extend_from_slice(&[0xab, 0xcd, 0, 1, 1, 2, 3, 4, 0xf8, 1, 2, 0, 2]);
	let batch = d.rtp(42, &full).unwrap();
	assert_eq!(batch.frames[0].data.as_ref(), &[0xf8, 1, 2]);
	let mut other = packet(65535, 55, true, &[]);
	other[1] = 97;
	assert!(d.rtp(43, &other).unwrap().frames.is_empty());
	other[11] = 2;
	assert!(d.rtp(44, &other).unwrap().frames.is_empty());
	assert_eq!(d.ignored(), 2);
	let f = &push(&mut d, 0, 5, true, &[0xf8])[0];
	assert_eq!((f.timestamp, f.loss), (6, 0));
	assert!(push(&mut d, 0, 777, true, &[0xf8]).is_empty());
	let f = &push(&mut d, 3, 1, true, &[0xf8])[0];
	assert_eq!((f.timestamp, f.loss), (2, 2));
	for end in 0..24 {
		assert!(receiver(OPUS).rtp(0, &full[..end]).is_err());
	}
	for bad in [0, 6] {
		*full.last_mut().unwrap() = bad;
		assert_eq!(receiver(OPUS).rtp(0, &full).unwrap_err(), Error::Rtp);
	}
}

fn sr(raw: u32) -> Vec<u8> {
	let mut data = vec![128, 200, 0, 6, 0, 0, 0, 1];
	data.extend_from_slice(&0x0102030405060708u64.to_be_bytes());
	data.extend_from_slice(&raw.to_be_bytes());
	data.extend_from_slice(&[0; 8]);
	data
}

#[test]
fn reports_before_and_after_wrap_leave_media_clock_alone() {
	let mut d = receiver(OPUS);
	assert!(d.rtcp(&sr(u32::MAX)).unwrap().is_empty());
	assert_eq!(
		d.rtp(0, &packet(5, 1, true, &[0])).unwrap().report,
		Some(SenderReport {
			ntp: 0x0102030405060708,
			timestamp: -2
		})
	);
	let mut compound = vec![128, 201, 0, 1, 0, 0, 0, 1];
	compound.extend(sr(0x80000001));
	let mut other = sr(5);
	other[7] = 3;
	compound.extend(other);
	compound.extend(sr(11));
	let reports = d.rtcp(&compound).unwrap();
	assert_eq!(
		reports.iter().map(|v| v.timestamp).collect::<Vec<_>>(),
		[-2147483648, 10]
	);
	assert_eq!(push(&mut d, 6, 2, true, &[0])[0].timestamp, 1);
	compound.push(0);
	assert_eq!(d.rtcp(&compound), Err(Error::Rtcp));
	for end in 0..28 {
		assert_eq!(receiver(OPUS).rtcp(&sr(5)[..end]), Err(Error::Rtcp));
	}
	for flag in [0, 129, 160] {
		let mut short = sr(0);
		short[0] = flag;
		assert_eq!(receiver(OPUS).rtcp(&short), Err(Error::Rtcp));
	}
}

#[test]
fn stap_a_and_fu_a_keep_parameters_and_timestamp() {
	let mut d = receiver(AVC);
	assert!(push(&mut d, 1, 10, false, &[0x78, 0, 2, 0x67, 2, 0, 2, 0x68, 3]).is_empty());
	assert!(push(&mut d, 2, 10, false, &[0x7c, 0x85, 0x84]).is_empty());
	assert!(push(&mut d, 3, 10, false, &[0x7c, 5, 5]).is_empty());
	let f = &push(&mut d, 4, 10, true, &[0x7c, 0x45])[0];
	assert_eq!(f.data.as_ref(), b"\0\0\0\x01g\x02\0\0\0\x01h\x03\0\0\0\x01e\x84\x05");
	assert_eq!(
		f.parameters,
		[
			ParameterSet::Sps(b"g\x02".as_slice().into()),
			ParameterSet::Pps(b"h\x03".as_slice().into())
		]
	);
	assert!(f.random_access);
	assert_eq!((f.timestamp, f.received, f.samples), (0, 4, None));
}

#[test]
fn hevc_ap_fragmented_sps_and_cra() {
	let mut d = receiver(HEVC);
	assert!(push(&mut d, 7, 90, false, &[98, 1, 161, 9]).is_empty());
	assert!(push(&mut d, 8, 90, false, &[98, 1, 97, 10]).is_empty());
	let f = &push(&mut d, 9, 90, true, &[96, 1, 0, 3, 68, 1, 6, 0, 3, 42, 1, 135])[0];
	assert!(f.random_access);
	assert_eq!(
		f.data.as_ref(),
		&[0, 0, 0, 1, 66, 1, 9, 10, 0, 0, 0, 1, 68, 1, 6, 0, 0, 0, 1, 42, 1, 135]
	);
	assert_eq!(
		f.parameters[0],
		ParameterSet::Sps([66, 1, 9, 10].as_slice().to_vec().into())
	);
	assert!(!push(&mut d, 10, 33, true, &[2, 1, 137])[0].random_access);
}

#[test]
fn holes_in_a_picture_never_emit_a_prefix_or_suffix() {
	for (fmt, first, last, next) in [
		(AVC, &[124, 133, 1][..], &[124, 69, 2][..], &[65, 131][..]),
		(HEVC, &[98, 1, 147, 1], &[98, 1, 83, 2], &[2, 1, 131]),
		(AAC, &[0, 16, 0, 24, 1], &[0, 16, 0, 24, 3], &[0, 16, 0, 8, 5]),
	] {
		let mut d = receiver(fmt);
		assert!(push(&mut d, 1, 5, false, first).is_empty());
		assert!(push(&mut d, 3, 5, true, last).is_empty());
		let f = &push(&mut d, 4, 6, true, next)[0];
		assert_eq!(f.loss, 1);
		assert_eq!(f.timestamp, 1);
		assert_eq!(push(&mut d, 5, 7, true, next)[0].loss, 0);
	}
}

#[test]
fn avc_decode_order_modes_share_the_rfc6184_receiver() {
	for mode in ["video H264/90000", "video H264/90000 packetization-mode=0", AVC] {
		let mut d = receiver(mode);
		assert_eq!(push(&mut d, 1, 0, true, &[0x65, 129]).len(), 1);
		assert!(push(&mut d, 2, 1, false, &[120, 0, 2, 103, 1]).is_empty());
		assert!(push(&mut d, 3, 1, false, &[124, 133, 129]).is_empty());
		let frames = push(&mut d, 4, 1, true, &[124, 69, 2]);
		assert_eq!(frames[0].data.as_ref(), &[0, 0, 0, 1, 103, 1, 0, 0, 0, 1, 101, 129, 2]);
		assert_eq!(frames[0].parameters.len(), 1);
		assert_eq!(
			d.rtp(5, &packet(5, 2, false, &[125, 133, 0, 0, 129])).unwrap_err(),
			Error::Payload
		);
	}
}

#[test]
fn aac_lbr_does_not_permit_fragmentation() {
	let mut lbr =
		receiver("audio mpeg4-generic/22050/1 config=1388;mode=AAC-lbr;sizeLength=6;indexLength=2;indexDeltaLength=2");
	assert_eq!(
		lbr.rtp(0, &packet(1, 0, false, &[0, 8, 8, 1])).unwrap_err(),
		Error::Payload
	);
}

#[test]
fn invalid_units_fail_as_a_whole() {
	for (fmt, payload) in [
		(AVC, &[0x78, 0, 2, 0x65, 1, 0, 2, 0x67][..]),
		(AVC, &[124, 133, 1]),
		(AVC, &[121, 1]),
		(AVC, &[0xe5, 1]),
		(HEVC, &[2, 0, 8]),
		(HEVC, &[96, 1, 0, 3, 2, 1, 1]),
		(HEVC, &[98, 1, 177, 7]),
		(AAC, &[0, 32, 0, 8, 0, 16, 1, 2]),
		(AAC, &[0, 16, 0, 8, 1, 2]),
		(AAC, &[0, 16, 0, 9, 1]),
		(OPUS, &[3, 0]),
		(OPUS, &[3, 13]),
		(OPUS, &[1, 2]),
		(OPUS, &[2, 252]),
		(OPUS, &[3, 65, 255]),
	] {
		assert_eq!(
			receiver(fmt).rtp(0, &packet(1, 0, true, payload)).unwrap_err(),
			Error::Payload,
			"{fmt} {payload:?}"
		);
	}
	let stream = stream(AVC);
	let mut d = Depacketizer::new(&stream.track().unwrap(), NonZeroUsize::new(6).unwrap()).unwrap();
	assert!(push(&mut d, 1, 0, false, &[124, 133, 7]).is_empty());
	assert_eq!(d.rtp(0, &packet(2, 0, true, &[124, 69, 8])).unwrap_err(), Error::Limit);
}

#[test]
fn raw_aac_multiple_frames_and_fragments() {
	let mut d = receiver(AAC);
	let frames = push(&mut d, 1, 100, true, &[0, 32, 0, 8, 0, 16, 1, 2, 3]);
	assert_eq!(frames.len(), 2);
	assert_eq!(frames[0].data.as_ref(), &[1]);
	assert_eq!(frames[1].data.as_ref(), &[2, 3]);
	assert_eq!((frames[1].timestamp, frames[1].samples), (1024, Some(1024)));
	assert!(push(&mut d, 2, 2148, false, &[0, 16, 0, 16, 4]).is_empty());
	let f = &push(&mut d, 3, 2148, true, &[0, 16, 0, 16, 5])[0];
	assert_eq!(f.data.as_ref(), &[4, 5]);
	assert_eq!((f.timestamp, f.received), (2048, 3));
	let mut d = receiver("audio mpeg4-generic/48000/2 config=1194;mode=AAC-lbr");
	let f = &push(&mut d, 1, 0, true, &[0, 8, 4, 7])[0];
	assert_eq!(f.samples, Some(960));
}

#[test]
fn opus_duration_and_framing() {
	for (packet, samples) in [
		(&[0xf8, 0xff, 0xfe][..], 960),
		(&[3, 12], 5760),
		(&[0x81, 8, 9], 240),
		(&[0x62, 1, 8, 9], 960),
		(&[0x83, 0xc2, 1, 1, 8, 9, 0], 240),
	] {
		let f = &push(&mut receiver(OPUS), 1, 0, false, packet)[0];
		assert_eq!(f.samples, Some(samples));
		assert_eq!(f.data.as_ref(), packet);
	}
}

#[test]
fn embedded_annex_b_start_codes_are_split_and_validated() {
	let mut d = receiver(AVC);
	let f = &push(&mut d, 1, 0, true, &[103, 2, 0, 0, 0, 1, 104, 3, 0, 0, 1, 101, 128])[0];
	assert_eq!(
		f.data.as_ref(),
		&[0, 0, 0, 1, 103, 2, 0, 0, 0, 1, 104, 3, 0, 0, 1, 101, 128]
	);
	assert_eq!(
		f.parameters,
		[
			ParameterSet::Sps([103, 2].as_slice().to_vec().into()),
			ParameterSet::Pps([104, 3].as_slice().to_vec().into()),
		]
	);
	assert!(f.random_access);
}

#[test]
fn single_fragment_and_mismatched_header_fus_are_accepted() {
	let f = &push(&mut receiver(AVC), 1, 0, true, &[124, 197, 128])[0];
	assert_eq!(f.data.as_ref(), &[0, 0, 0, 1, 101, 128]);

	let mut d = receiver(HEVC);
	assert!(push(&mut d, 1, 0, false, &[98, 1, 129, 128]).is_empty());
	// An empty FU is ignored without dropping the unfinished picture.
	assert!(push(&mut d, 2, 0, false, &[98, 1, 1]).is_empty());
	let f = &push(&mut d, 3, 0, true, &[98, 2, 65])[0];
	assert_eq!(f.data.as_ref(), &[0, 0, 0, 1, 2, 1, 128]);

	let mut d = receiver(AVC);
	assert!(push(&mut d, 1, 0, false, &[124, 133, 128]).is_empty());
	let f = &push(&mut d, 2, 0, true, &[92, 69, 1])[0];
	assert_eq!(f.data.as_ref(), &[0, 0, 0, 1, 101, 128, 1]);
}

#[test]
fn unfinished_fus_still_fail_at_markers() {
	for (fmt, payload) in [(AVC, &[124, 133, 128][..]), (HEVC, &[98, 1, 129, 128][..])] {
		assert_eq!(
			receiver(fmt).rtp(0, &packet(1, 0, true, payload)).unwrap_err(),
			Error::Payload
		);
	}
}

proptest! {
	#[test]
	fn extends_arbitrary_signed_steps(initial in any::<u32>(), steps in prop::collection::vec(any::<i32>(),1..64)) {
		let mut d=receiver(OPUS);
		let mut sum=0i64;
		push(&mut d,0,initial,true,&[0]);
		for (n,step) in steps.into_iter().enumerate() {
			sum+=i64::from(step);
			let raw=initial.wrapping_add(sum as u32);
			let f=&push(&mut d,n as u16+1,raw,true,&[0])[0];
			prop_assert_eq!(f.timestamp,sum);
		}
	}
}

#[test]
fn timestamp_boundaries_keep_prefixes_and_receive_times() {
	let mut d = receiver(AVC);
	assert!(push(&mut d, 1, 90, false, &[0x67, 2]).is_empty());
	assert!(push(&mut d, 2, 90, false, &[0x68, 3]).is_empty());
	assert!(push(&mut d, 3, 120, false, &[0x65, 0x80]).is_empty());
	let mut other = packet(4, 0, true, &[0]);
	other[1] = 97;
	assert!(d.rtp(4, &other).unwrap().frames.is_empty());
	let frames = push(&mut d, 5, 100, true, &[0x41, 0x80]);
	assert_eq!(frames.len(), 2);
	assert_eq!(
		(frames[0].timestamp, frames[0].received, frames[0].parameters.len()),
		(30, 3, 2)
	);
	assert!(frames[0].random_access);
	assert_eq!((frames[1].timestamp, frames[1].received), (10, 5));
	assert!(!frames[1].random_access);
}

#[test]
fn aac_join_or_loss_of_the_first_fragment_drops_the_tail() {
	for join in [true, false] {
		for count in [1, 2] {
			let mut d = receiver(AAC);
			if !join {
				assert_eq!(push(&mut d, 0, 0, true, &[0, 16, 0, 8, 1]).len(), 1);
			}
			for n in 1..=count {
				assert!(push(&mut d, 1 + n, 100, n == count, &[0, 16, 0, 24, 3]).is_empty());
			}
			let f = &push(&mut d, 2 + count, 200, true, &[0, 16, 0, 8, 4])[0];
			assert_eq!(f.loss, u64::from(!join));
			assert_eq!(f.data.as_ref(), &[4]);
		}
	}
}

#[test]
fn missing_fu_start_after_marked_sets_drops_the_picture() {
	let mut d = receiver(AVC);
	assert!(push(&mut d, 1, 0, true, &[0x67, 2]).is_empty());
	assert!(push(&mut d, 2, 0, true, &[0x68, 3]).is_empty());
	assert!(push(&mut d, 4, 0, true, &[124, 69, 4]).is_empty());
	let f = &push(&mut d, 5, 1, true, &[0x65, 0x80])[0];
	assert_eq!((f.loss, f.parameters.len()), (1, 0));
}

#[test]
fn reordered_sequence_does_not_mask_a_clock_reset() {
	let mut d = receiver(OPUS);
	push(&mut d, 40000, 0, true, &[0]);
	assert_eq!(d.rtp(1, &packet(10000, 1, true, &[0])).unwrap_err(), Error::Rtp);
}

#[test]
fn a_partial_first_picture_is_never_a_random_access_point() {
	for (fmt, head, tail) in [
		(AVC, &[101, 128][..], &[101, 64][..]),
		(HEVC, &[38, 1, 128], &[38, 1, 64]),
	] {
		let mut d = receiver(fmt);
		assert!(push(&mut d, 0, 0, true, tail).is_empty());
		assert!(push(&mut d, 1, 1, false, head).is_empty());
		let frames = push(&mut d, 2, 1, true, tail);
		assert!(frames[0].random_access);
		assert_eq!(frames[0].data.len(), head.len() + tail.len() + 8);
		assert!(push(&mut d, 4, 2, true, tail).is_empty());
		assert_eq!(push(&mut d, 5, 3, true, head)[0].loss, 1);
	}
}

#[test]
fn immediate_and_gradual_recovery_sei() {
	for (recovery, expected) in [(0x84, true), (0x40, false)] {
		let mut d = receiver(AVC);
		// Emulation prevention in the preceding message does not count against its size.
		assert!(push(&mut d, 0, 0, false, &[6, 5, 3, 0, 0, 3, 1, 6, 1, recovery, 128]).is_empty());
		assert_eq!(push(&mut d, 1, 0, true, &[65, 128])[0].random_access, expected);
		assert!(!push(&mut d, 2, 1, true, &[65, 128])[0].random_access);
	}
}

#[test]
fn header_only_sequence_and_stream_end_units() {
	for (fmt, picture, end) in [
		(AVC, &[65, 128][..], &[10][..]),
		(AVC, &[65, 128], &[11]),
		(HEVC, &[2, 1, 128], &[72, 1]),
		(HEVC, &[2, 1, 128], &[74, 1]),
	] {
		let mut d = receiver(fmt);
		assert!(push(&mut d, 0, 0, false, picture).is_empty());
		assert!(push(&mut d, 1, 0, true, end)[0].data.ends_with(end));
	}
}
