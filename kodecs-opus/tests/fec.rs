//! In-band loss recovery. Reference values from scalar libopus 1.6.1 with
//! OPUS_APPLICATION_VOIP, OPUS_SIGNAL_VOICE, default complexity and 10% packet loss.
#![forbid(unsafe_code)]
use std::num::NonZeroU32;

use kodecs_opus::{Application, Channels, Decoder, Encoder, Error, InbandFec, Mapping, SampleRate, Signal, packet};

fn encoder(bitrate: u32) -> Encoder {
	let mut enc = Encoder::new(SampleRate::Hz48000, Channels::Mono, Application::Voip).unwrap();
	enc.set_signal(Signal::Voice);
	enc.set_bitrate(NonZeroU32::new(bitrate).unwrap()).unwrap();
	enc.set_packet_loss_perc(10).unwrap();
	enc.set_inband_fec(InbandFec::On);
	enc
}
fn decoder() -> Decoder {
	Decoder::new(SampleRate::Hz48000, &Mapping::mono()).unwrap()
}

fn packets(enc: &mut Encoder) -> Vec<Vec<u8>> {
	let frame: [i16; 960] = std::array::from_fn(|i| (((i % 240) as i16 - 120).abs() - 60) * 160);
	(0..6)
		.map(|_| {
			let mut packet = vec![0; 4000];
			let len = enc.encode(&frame, &mut packet).unwrap();
			packet.truncate(len);
			packet
		})
		.collect()
}

#[test]
fn lost_fourth_frame_matches_reference_and_carrier_is_still_decodable() {
	for (bps, recovered_range, normal_range, expected) in [
		(
			24000,
			96405356,
			313800032,
			[1680, -1552, 1772, -1659, 1734, -1706, 1561, -1767],
		),
		(
			32000,
			4080237408,
			288764416,
			[1814, -1860, 1739, -1636, 1471, -1938, 1596, -2129],
		),
	] {
		let packets = packets(&mut encoder(bps));
		let mut dec = decoder();
		let mut plc = decoder();
		let mut out = [0; 960];
		for packet in &packets[..3] {
			dec.decode(packet, &mut out).unwrap();
			plc.decode(packet, &mut out).unwrap();
		}
		let carrier = &packets[4];
		assert_eq!(packet::has_lbrr(carrier), Ok(true));
		assert_eq!(dec.decode_fec(carrier, &mut out), Ok(960));
		assert_eq!(dec.final_range(), recovered_range);
		assert_eq!(std::array::from_fn::<_, 8, _>(|i| out[i * 120]), expected);
		let mut concealed = [0; 960];
		plc.conceal(&mut concealed).unwrap();
		assert_ne!(out, concealed);
		assert_eq!(dec.decode(carrier, &mut out), Ok(960));
		assert_eq!(dec.final_range(), normal_range);
	}
}

#[test]
fn rejects_invalid_settings_and_preserves_settings_across_reset() {
	let mut enc = encoder(32000);
	assert_eq!(enc.set_packet_loss_perc(101), Err(Error::BadArg));
	assert_eq!(enc.set_packet_loss_perc(255), Err(Error::BadArg));
	let original = packets(&mut enc);
	enc.reset();
	assert_eq!(packets(&mut enc), original);
	for (policy, loss) in [(InbandFec::Off, 10), (InbandFec::On, 0)] {
		enc.set_inband_fec(policy);
		enc.set_packet_loss_perc(loss).unwrap();
		enc.reset();
		assert!(packets(&mut enc).iter().all(|p| !packet::has_lbrr(p).unwrap()));
	}
}

#[test]
fn burst_conceals_prefix_and_recovers_only_last_frame() {
	let packets = packets(&mut encoder(32000));
	let (mut a, mut b) = (decoder(), decoder());
	let mut joined = [0.; 1920];
	let mut split = [0.; 1920];
	for p in &packets[..2] {
		a.decode_float(p, &mut joined).unwrap();
		b.decode_float(p, &mut split).unwrap();
	}
	a.decode_fec_float(&packets[4], &mut joined).unwrap();
	b.conceal_float(&mut split[..960]).unwrap();
	b.decode_fec_float(&packets[4], &mut split[960..]).unwrap();
	assert_eq!(joined, split);
	assert_eq!(a.final_range(), b.final_range());
}

#[test]
fn multistream_recovers_each_elementary_stream() {
	let packets = packets(&mut encoder(24000));
	let mut multi = Decoder::new(SampleRate::Hz48000, &Mapping::new(2, 0, vec![0, 1]).unwrap()).unwrap();
	let mut mono = decoder();
	for (index, p) in packets.iter().enumerate() {
		if index == 3 {
			continue;
		}
		assert_eq!(p[0] & 3, 0);
		assert!(p.len() < 253);
		let mut combined = vec![p[0], (p.len() - 1) as u8];
		combined.extend_from_slice(&p[1..]);
		combined.extend_from_slice(p);
		let mut left = [0; 960];
		let mut both = [0; 1920];
		if index == 4 {
			multi.decode_fec(&combined, &mut both).unwrap();
			mono.decode_fec(p, &mut left).unwrap();
		} else {
			multi.decode(&combined, &mut both).unwrap();
			mono.decode(p, &mut left).unwrap();
		}
		assert!(
			both.as_chunks::<2>()
				.0
				.iter()
				.copied()
				.zip(left)
				.all(|(pair, v)| pair == [v, v])
		);
	}
}

#[test]
fn framing_and_duration_errors_do_not_advance_state() {
	let packets = packets(&mut encoder(32000));
	let mut dec = decoder();
	let mut out = [42; 960];
	assert_eq!(dec.decode_fec(&packets[1], &mut out[..959]), Err(Error::BadArg));
	assert!(dec.decode_fec(&[3], &mut out).is_err());
	assert!(packet::has_lbrr(&[]).is_err());
	assert_eq!(packet::has_lbrr(&[0xf8, 0xff, 0xfe]), Ok(false));
	assert_eq!(out, [42; 960]);
	dec.decode(&packets[0], &mut out).unwrap();
	let mut reference = [0; 960];
	decoder().decode(&packets[0], &mut reference).unwrap();
	assert_eq!(out, reference);
}

#[test]
fn celt_or_a_short_gap_uses_concealment() {
	let mut enc = encoder(32000);
	let mut carrier = [0; 1276];
	let size = enc.encode(&[200; 240], &mut carrier).unwrap();
	let celt = &carrier[..size];
	assert!(!packet::has_lbrr(celt).unwrap());
	for next in [celt, packets(&mut enc)[4].as_slice()] {
		let mut a = decoder();
		let mut b = decoder();
		let mut out = [0; 240];
		a.decode(celt, &mut out).unwrap();
		b.decode(celt, &mut out).unwrap();
		let mut reference = [0; 240];
		b.conceal(&mut reference).unwrap();
		a.decode_fec(next, &mut out).unwrap();
		assert_eq!(out, reference);
		assert_eq!(a.final_range(), b.final_range());
	}
}

#[test]
fn signal_policy_respects_music_and_switches_back_to_voice() {
	let mut enc = encoder(64000);
	enc.set_signal(Signal::Music);
	enc.set_inband_fec(InbandFec::ExceptMusic);
	let music = packets(&mut enc);
	assert!(music.iter().all(|p| p[0] >> 3 >= 16));
	enc.set_signal(Signal::Voice);
	enc.set_bitrate(NonZeroU32::new(32000).unwrap()).unwrap();
	let voice = packets(&mut enc);
	assert!(voice.iter().any(|p| packet::has_lbrr(p).unwrap()));
	enc.set_packet_loss_perc(0).unwrap();
	let unprotected = packets(&mut enc);
	assert!(unprotected[1..].iter().all(|p| !packet::has_lbrr(p).unwrap()));
}
