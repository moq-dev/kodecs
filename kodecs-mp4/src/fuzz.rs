//! Shared by the nightly libFuzzer shims and stable corpus replay.
#![forbid(unsafe_code)]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects
	)
)]
use crate::{Fragment, Init, Result, api, boxes::id, inspect::entries, mp4::Index, tables::*, writer};
use std::num::NonZeroU32;

/// Exercise typed traversal and raw framing separately, including truncated input.
pub fn metadata(data: &[u8]) {
	if let Ok(init) = Init::parse(data) {
		for track in init.tracks().flatten() {
			for _ in track.entries() {}
		}
		for _ in init.defaults() {}
	}
	if let Ok(fragment) = Fragment::parse(data) {
		for _ in fragment.tracks() {}
	}
	let _ = api::esds(data);
	let _ = api::audio_esds(data);
	if let Ok((version, raw)) = api::descriptions(data) {
		let mut encoded = Vec::new();
		for entry in entries(raw, version).flatten() {
			let _ = writer::entry(&mut encoded, entry);
		}
	}
	if let Ok(header) = api::header(data) {
		for version in 0..2 {
			let _ = api::describe(
				header.kind,
				data.get(usize::from(header.header_len)..).unwrap_or_default(),
				version,
			);
		}
		if let Some(n) = header.size {
			let _ = writer::write_header(&mut Vec::new(), header.kind, n);
		}
	}
	if let Ok(text) = core::str::from_utf8(data) {
		let _ = writer::nul_terminated(&mut Vec::new(), text);
		let _ = writer::timing(&mut Vec::new(), id(b"mdhd"), NonZeroU32::MIN, None, Some(text));
	}
}

/// Index a file, and check what the index promises of any input.
pub fn index(data: &[u8]) {
	let Ok(index) = Index::parse(data) else { return };
	let mut count = 0usize;
	for track in &index.tracks {
		let _ = track.entry();
		assert_ne!(track.timescale, 0);
		assert!(track.samples.first().is_none_or(|sample| sample.keyframe));
		for sample in &track.samples {
			let range = usize::try_from(sample.offset).ok().and_then(|start| {
				let end = start.checked_add(usize::try_from(sample.size).ok()?)?;
				data.get(start..end)
			});
			assert!(range.is_some_and(|bytes| !bytes.is_empty()));
		}
		count = count.saturating_add(track.samples.len());
	}
	assert!(count <= data.len());
}

/// Never exhaust a count-only table. A single row suffices to exercise
/// the field layout and leaves work proportional to input bytes.
pub fn tables(data: &[u8]) {
	let _ = probe(data);
	if let Ok(t) = TrunView::new(data) {
		let _ = t.data_offset();
		let _ = t.iter().next();
	}
	if let Ok(t) = StszView::new(data) {
		if let Some(size) = t.constant() {
			let _ = writer::constant_sizes(&mut Vec::new(), size, 1);
		}
		let _ = t.iter().next();
	}
}

fn probe(data: &[u8]) -> Result<()> {
	macro_rules! check {
        ($($view:ident),*) => {
            $(if let Ok(t) = $view::new(data) { t.iter().next().transpose()?; })*
        }
    }
	check!(CttsView, SttsView, StscView, StcoView, Co64View, StssView, ElstView);
	Ok(())
}

/// Exercise the streaming fMP4 event path at arbitrary input boundaries.
pub fn fmp4(data: &[u8]) {
	use crate::fmp4::{Demux, Limits};
	let limits = Limits {
		metadata: 2 * 1024 * 1024,
		samples: 131_072,
		media: 64 * 1024 * 1024,
	};
	for mut demux in [Demux::with_limits(limits), Demux::standalone(limits)] {
		if data.chunks(97).all(|chunk| demux.push(chunk, |_| {}).is_ok()) {
			let _ = demux.finish();
		} else {
			assert_eq!(demux.push(&[], |_| unreachable!()), Err(crate::Error::State));
			assert_eq!(demux.finish(), Err(crate::Error::State));
		}
	}
}

/// Build one bounded fragment, then feed it back through the streaming reader.
pub fn fmp4_roundtrip(data: &[u8]) {
	if data.is_empty() {
		return;
	}
	let data = data.get(..data.len().min(1024 * 1024)).unwrap_or(data);
	let width = (data.len() / 4).max(1);
	let mut original = Vec::new();
	let mut flag_values = Vec::new();
	for (index, bytes) in data.chunks(width).take(4).enumerate() {
		let duration = u32::from(data.get(index).copied().unwrap_or(1)).max(1);
		let flags = u32::from(index.checked_add(4).and_then(|at| data.get(at)).copied().unwrap_or(0));
		flag_values.push(flags);
		let composition = i64::from(i8::from_ne_bytes([index
			.checked_add(8)
			.and_then(|at| data.get(at))
			.copied()
			.unwrap_or(0)]));
		let sample = crate::fmp4::Input::new(bytes, duration, composition);
		original.push(sample);
	}
	let mut encoded = Vec::new();
	if crate::fmp4::Mux::new(crate::fmp4::Limits {
		metadata: 2 * 1024 * 1024,
		samples: 4,
		media: 1024 * 1024,
	})
	.fragment(
		crate::fmp4::Run::new(1, 1, 0, crate::fmp4::RunFlags::PerSample(&flag_values)),
		&original,
		|chunk| encoded.extend_from_slice(chunk),
	)
	.is_err()
	{
		return;
	}
	let first = read_fragment(&encoded);
	assert!(first.is_ok(), "Mux output failed to demux: {first:?}");
	let Ok(first) = first else { return };
	assert_eq!(first.len(), original.len());
	for ((sample, input), flags) in first.iter().zip(&original).zip(&flag_values) {
		assert_eq!(sample.0.size as usize, input.data.len());
		assert_eq!(sample.0.duration, input.duration);
		assert_eq!(sample.0.flags, *flags);
		assert_eq!(sample.0.composition, input.composition.unwrap_or(0));
		assert_eq!(sample.1.as_slice(), input.data);
	}
	let inputs = first
		.iter()
		.map(|(sample, bytes)| crate::fmp4::Input {
			data: bytes,
			duration: sample.duration,
			composition: Some(sample.composition),
		})
		.collect::<Vec<_>>();
	let mut second = Vec::new();
	if crate::fmp4::Mux::mp4_atom(crate::fmp4::Limits {
		metadata: 2 * 1024 * 1024,
		samples: 4,
		media: 1024 * 1024,
	})
	.fragment(
		crate::fmp4::Run {
			defaults: crate::Defaults {
				id: first.first().map(|sample| sample.0.id).unwrap_or(1),
				description: first.first().map(|sample| Some(sample.0.description)).unwrap_or(None),
				duration: None,
				size: None,
				flags: None,
			},
			sequence: 1,
			decode_time: first.first().map(|sample| sample.0.dts).unwrap_or(0),
			flags: crate::fmp4::RunFlags::PerSample(&flag_values),
			explicit_sizes: true,
		},
		&inputs,
		|chunk| second.extend_from_slice(chunk),
	)
	.is_err()
	{
		return;
	}
	let again = read_fragment(&second);
	assert!(again.is_ok(), "re-encoded output failed to demux: {again:?}");
	let Ok(again) = again else { return };
	assert_eq!(again, first);
}

fn read_fragment(data: &[u8]) -> crate::Result<Vec<(crate::fmp4::Sample, Vec<u8>)>> {
	let mut demux = crate::fmp4::Demux::with_limits(crate::fmp4::Limits {
		metadata: 2 * 1024 * 1024,
		samples: 4,
		media: 1024 * 1024,
	});
	let mut sample = None;
	let mut payload = Vec::new();
	let mut samples = Vec::new();
	let mut result = Ok(());
	for chunk in data.chunks(97) {
		if result.is_err() {
			break;
		}
		result = demux.push(chunk, |event| match event {
			crate::fmp4::Event::Start(value) => {
				sample = Some(value);
				payload.clear();
			}
			crate::fmp4::Event::Data(bytes) => payload.extend_from_slice(bytes),
			crate::fmp4::Event::End => {
				if let Some(sample) = sample.take() {
					samples.push((sample, core::mem::take(&mut payload)));
				}
			}
			crate::fmp4::Event::Init(_) | crate::fmp4::Event::Fragment(_) => {}
		});
	}
	result?;
	demux.finish()?;
	Ok(samples)
}

/// Recover arbitrary recordings. A successful repair must be a fixed point.
pub fn repair(data: &[u8]) {
	use crate::mp4::{Finish, Operation, Repair};
	use std::io::{Cursor, Write};
	fn recover(bytes: &[u8]) -> Result<Option<Finish>> {
		let len = bytes.len() as u64;
		let mut reader = Repair::new(
			len,
			crate::fmp4::Limits {
				metadata: bytes.len(),
				samples: len,
				media: len,
			},
		);
		while let Some(range) = reader.next_range() {
			let range = range.start as usize..range.end as usize;
			assert!(!range.is_empty());
			let part = bytes.get(range);
			assert!(part.is_some());
			reader.push(part.unwrap_or_default())?;
		}
		reader.finish(&[])
	}
	let Ok(Some(plan)) = recover(data) else { return };
	let mut file = Cursor::new(data.to_vec());
	for op in plan.operations() {
		match op {
			Operation::Truncate(n) => file.get_mut().truncate(n as usize),
			Operation::Write(at, bytes) => {
				assert!(at <= file.get_ref().len() as u64);
				file.set_position(at);
				assert!(file.write_all(bytes).is_ok());
			}
			Operation::Sync => {}
		}
	}
	assert!(matches!(recover(file.get_ref()), Ok(None)));
}
