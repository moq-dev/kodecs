//! Record one second of Opus silence. Optionally save the finished file.
use kodecs_mp4::{
	FourCC,
	fmp4::{Brands, Demux, Event, InitTrack, Input, Limits, Mux, Run, RunFlags, TrackKind},
	mp4::{Chapter, Index, Operation, Time, Writer},
};
use std::{
	io::{Cursor, Write},
	num::{NonZeroU32, NonZeroU64},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let limits = Limits {
		metadata: 4096,
		samples: 50,
		media: 4096,
	};
	// AudioSampleEntry: data reference 1, mono, 16 bits, 48 kHz.
	let mut entry = vec![0; 28];
	entry[7] = 1;
	entry[17] = 1;
	entry[19] = 16;
	entry[24..26].copy_from_slice(&48_000u16.to_be_bytes());
	// dOps: version 0, one channel, no pre-skip, 48 kHz, no gain or mapping.
	entry.extend_from_slice(b"\0\0\0\x13dOps\0\x01\0\0\0\0\xbb\x80\0\0\0");
	let track = InitTrack {
		id: NonZeroU32::MIN,
		timescale: NonZeroU32::new(48_000).unwrap(),
		kind: TrackKind::Audio,
		entry_kind: FourCC::new(*b"Opus"),
		entry_body: &entry,
		duration: 960,
		size: 3,
		flags: 0,
		media_start: None,
	};
	let mut init = Vec::new();
	Mux::init(
		Brands {
			major: FourCC::new(*b"isom"),
			minor: 0,
			compatible: &[FourCC::new(*b"iso6")],
		},
		&[track],
		|bytes| init.extend_from_slice(bytes),
	)?;

	let packet = &[0xf8, 0xff, 0xfe];
	let samples = [Input::new(packet, 960, 0); 50];
	let mut fragment = Vec::new();
	let run = Run::new(track.id.get(), 1, 0, RunFlags::PerSample(&[0; 50]));
	Mux::new(limits).fragment(run, &samples, |b| fragment.extend_from_slice(b))?;
	let mut demux = Demux::with_limits(limits);
	demux.push(&init, |_| {})?;
	let mut delivered = 0;
	demux.push(&fragment, |event| {
		if let Event::Data(bytes) = event {
			assert_eq!(bytes, packet);
			delivered += 1;
		}
	})?;
	demux.finish()?;
	assert_eq!(delivered, samples.len());

	let (mut writer, mut file) = Writer::new(&init, limits, None)?;
	file.extend(writer.fragment(&fragment, &[])?);
	file.extend(fragment);
	let chapter = Chapter {
		time: Time {
			ticks: 0,
			scale: NonZeroU64::MIN,
		},
		title: "Silence",
	};
	for operation in writer.finish(&[chapter])?.operations() {
		match operation {
			Operation::Truncate(len) => file.truncate(len.try_into()?),
			Operation::Write(offset, data) => {
				let mut cursor = Cursor::new(&mut file);
				cursor.set_position(offset);
				cursor.write_all(data)?;
			}
			Operation::Sync => {} // In memory. A file on disk would need sync_all().
			_ => return Err("unsupported operation".into()),
		}
	}
	let index = Index::parse(&file)?;
	let track = &index.tracks[0];
	assert_eq!(track.samples.len(), samples.len());
	for (i, sample) in track.samples.iter().enumerate() {
		assert_eq!(sample.pts, i as u64 * 960);
		let at = usize::try_from(sample.offset)?;
		assert_eq!(&file[at..at + sample.size as usize], packet);
	}
	if let Some(path) = std::env::args_os().nth(1) {
		std::fs::write(path, file)?;
	}
	println!("Indexed {} Opus packets", track.samples.len());
	Ok(())
}
