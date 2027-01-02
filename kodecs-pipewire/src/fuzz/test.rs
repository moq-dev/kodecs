use super::*;

/// Every seed decodes, so the fuzzer starts from valid frames.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		// Miri takes minutes over all eight offsets, so it decodes at an aligned, an odd, and a
		// four-byte one: the kinds of misalignment a read can meet.
		if cfg!(miri) && !matches!(seed.data[0], 0 | 1 | 4) {
			continue;
		}
		match seed.target {
			"spa_pod" => assert!(spa_pod(&seed.data), "seed {index} refused"),
			target => panic!("seed {index} names unknown target {target}"),
		}
	}
}

/// Every seed value decodes back to itself, which a decoder and serializer that agree on a wrong
/// encoding would fail. Encodings stand in for values so NaN compares equal.
#[test]
fn values_round_trip() {
	for value in values() {
		let encoded = encode(&value);
		let (rest, decoded) = PodDeserializer::deserialize_any_from(&encoded).expect("a seed did not decode");
		assert!(rest.is_empty());
		assert_eq!(encode(&decoded), encoded, "{value:?} decoded as {decoded:?}");
	}
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays fixed
/// on the stable toolchain, in the suite CI already runs.
#[test]
fn regressions() {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("fuzz/regressions");

	for (name, target) in TARGETS {
		let dir = root.join(name);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			continue;
		}
		let entries = std::fs::read_dir(&dir).expect("could not read the regression directory");
		for entry in entries {
			let path = entry.expect("could not read the regression directory").path();
			let data = std::fs::read(&path).expect("could not read a regression input");
			target(&data);
		}
	}
}

#[test]
fn pod_allocations_are_fallible() {
	fn check<T>(mut run: impl FnMut() -> std::io::Result<T>) {
		for n in 0.. {
			let (failed, result) = refuse(n, &mut run);
			if !failed {
				assert!(n > 0);
				result.unwrap();
				return;
			}
			assert_eq!(result.err().unwrap().kind(), std::io::ErrorKind::OutOfMemory);
		}
	}

	let value = Value::Object(Object {
		type_: SpaTypes::ObjectParamFormat.as_raw(),
		id: ParamType::Format.as_raw(),
		properties: vec![
			Property::new(1, Value::Id(Id(1))),
			Property::new(2, Value::Id(Id(1))),
			Property::new(3, Value::String("front".into())),
			Property::new(4, Value::Bytes(vec![42; 32])),
			Property::new(
				F::AudioPosition.as_raw(),
				Value::ValueArray(ValueArray::Id(vec![Id(3), Id(4)])),
			),
		],
	});
	let pod = PodBuf::new(&value).unwrap();
	check(|| PodBuf::new(&value));
	check(|| pod.as_object());
	check(|| PodDeserializer::deserialize_any_from(pod.as_bytes()));
	// Negotiation never allocates, even for a position list.
	let (allocated, result) = refuse(0, || {
		format_utils::parse_format(&pod)?;
		AudioInfoRaw::new().parse(&pod)?;
		VideoInfoRaw::new().parse(&pod)
	});
	result.unwrap();
	assert!(!allocated);
}
