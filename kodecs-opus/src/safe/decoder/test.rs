use super::*;

#[test]
fn rates_and_layouts() {
	assert_eq!(SampleRate::try_from(44_100), Err(Error::BadArg));
	assert_eq!(Mapping::new(1, 2, vec![0, 1]), Err(Error::BadArg));
	assert_eq!(Mapping::new(1, 0, vec![1]), Err(Error::BadArg));
	assert_eq!(Mapping::new(1, 0, vec![]), Err(Error::BadArg));
	assert_eq!(Mapping::mono(), Mapping::new(1, 0, vec![0]).unwrap());
	assert_eq!(Mapping::stereo(), Mapping::new(1, 1, vec![0, 1]).unwrap());

	let mapping = Mapping::new(2, 1, vec![2, 0, 1, 255]).unwrap();
	assert_eq!(mapping.streams(), 2);
	assert_eq!(mapping.coupled(), 1);
	assert_eq!(mapping.channels(), 4);
	assert_eq!(mapping.table(), [2, 0, 1, 255]);
	for hz in [8000, 12000, 16000, 24000, 48000] {
		let rate = SampleRate::try_from(hz).unwrap();
		let mut decoder = Decoder::new(rate, &mapping).unwrap();
		assert_eq!(decoder.sample_rate().hz(), hz);
		assert_eq!(decoder.channels(), mapping.channels());
		let unit = hz as usize / 400;
		for units in [1, 48] {
			let samples = unit * units;
			assert_eq!(decoder.conceal(&mut vec![0; samples * 4]), Ok(samples));
			assert_eq!(decoder.conceal_float(&mut vec![0.; samples * 4]), Ok(samples));
		}
		assert_eq!(decoder.conceal(&mut vec![0; unit * 49 * 4]), Err(Error::BadArg));
	}
}

#[test]
fn gain_rounds_in_range() {
	assert_eq!(Gain::from_db(0.0), Ok(Gain::ZERO));
	assert_eq!(Gain::from_db(-3.0), Ok(Gain::from_q7_8(-768)));
	assert_eq!(Gain::from_db(0.5 / 256.).unwrap().q7_8(), 1);
	assert_eq!(Gain::from_db(-0.5 / 256.).unwrap().q7_8(), -1);
	for raw in i16::MIN..=i16::MAX {
		assert_eq!(Gain::from_db(f32::from(raw) / 256.), Ok(Gain::from_q7_8(raw)));
	}
	for db in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -128.001, 127.997, 128.0] {
		assert_eq!(Gain::from_db(db), Err(Error::BadArg));
	}
}

#[test]
fn empty_packets_never_conceal() {
	let mut decoder = Decoder::new(SampleRate::Hz48000, &Mapping::stereo()).unwrap();
	let mut int = [42; 1920];
	let mut float = [42.; 1920];
	assert_eq!(decoder.decode(&[], &mut int), Err(Error::InvalidPacket));
	assert_eq!(decoder.decode_float(&[], &mut float), Err(Error::InvalidPacket));
	assert_eq!(decoder.decode_fec(&[], &mut int), Err(Error::InvalidPacket));
	assert_eq!(decoder.decode_fec_float(&[], &mut float), Err(Error::InvalidPacket));
	assert_eq!(decoder.decode_float(&[0xff; 3], &mut float), Err(Error::InvalidPacket));
	assert_eq!(int, [42; 1920]);
	assert_eq!(float, [42.; 1920]);
}

#[test]
fn recovery_requires_an_exact_interval_and_decode_accepts_spare_room() {
	let mut decoder = Decoder::new(SampleRate::Hz48000, &Mapping::stereo()).unwrap();
	let packet = &[0xf8, 0xff, 0xfe]; // 20 ms of silence.
	let mut int = [42; 2 * 5880];
	let mut float = [42.; 2 * 5880];
	for len in [0, 2 * 119, 2 * 960 + 1, 2 * 5880] {
		assert_eq!(decoder.conceal(&mut int[..len]), Err(Error::BadArg));
		assert_eq!(decoder.conceal_float(&mut float[..len]), Err(Error::BadArg));
		assert_eq!(decoder.decode_fec(packet, &mut int[..len]), Err(Error::BadArg));
		assert_eq!(decoder.decode_fec_float(packet, &mut float[..len]), Err(Error::BadArg));
	}
	assert_eq!(decoder.decode(packet, &mut int[..1921]), Err(Error::BadArg));
	assert_eq!(decoder.decode_float(packet, &mut float[..1921]), Err(Error::BadArg));
	assert_eq!(int, [42; 2 * 5880]);
	assert_eq!(float, [42.; 2 * 5880]);
	assert_eq!(decoder.decode(packet, &mut int), Ok(960));
	assert_eq!(decoder.decode_float(packet, &mut float), Ok(960));
	assert!(int[1920..].iter().all(|&v| v == 42));
	assert!(float[1920..].iter().all(|&v| v == 42.));
}
