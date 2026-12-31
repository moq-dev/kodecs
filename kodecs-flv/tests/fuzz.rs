//! Replays the fuzz targets' seeds and regressions on the stable toolchain.
#![forbid(unsafe_code)]

mod support;
use std::path::Path;
use support::{flv_demux, flv_media, flv_script};

#[test]
fn seeds() {
	// A header, then a legacy AVC, an Enhanced RTMP metadata, and a script tag. The last byte is the
	// stride, so the longer script tag also arrives in pieces.
	let file = [
		b"FLV\x01\x05\0\0\0\x09\0\0\0\0".as_slice(),
		b"\x09\0\0\x06\0\0\0\0\0\0\0\x17\x01\xff\xff\xfeX\0\0\0\x11",
		b"\x09\0\0\x26\0\0\0\0\0\0\0\xd4av01\x02\0\x09colorInfo\x03\0\x0bcolorConfig\x03\0\0\x09\0\0\x09\0\0\0\x31",
		b"\x12\0\0\x11\0\0\0\0\0\0\0\x02\0\x0aonMetaData\x03\0\0\x09\0\0\0\x1c",
	]
	.concat();
	assert!(flv_demux(&file));
	assert!(!flv_demux(&file[..file.len() - 1]));
	assert!(!flv_demux(b"FLV\x02\x05\0\0\0\x09\0\0\0\0"));
	assert!(!flv_demux(b""));

	for body in [
		b"\xaf\0\x12\x10".as_slice(),
		b"\x2f\xff\xfa\0",
		b"\x95\0Opus\x07OpusHead",
		b"\x95\x11Opus\x05\0\0\x01x\x06\0\0\x01y",
		b"\x95\x21.mp3\0\0\0\0????\xff\0\0\x01x",
		b"\x17\0\0\0\0avcC",
		b"\x91vvc1\0\x01\x90ab",
		b"\x96\x21avc1\x03\0\0\x05\xff\xff\xffabav01\x07\0\0\x01c",
	] {
		assert!(flv_media(body), "refused {body:x?}");
	}
	assert!(!flv_media(b"\x12"));
	assert!(!flv_media(b""));

	let script = b"\x02\0\x0aonMetaData\x08\0\0\0\0\0\x01k\x0a\0\0\0\x02\x05\x03\0\0\x09\0\0\x09";
	assert!(flv_script(script));
	assert!(!flv_script(&script[..script.len() - 1]));
}

/// Replay the inputs committed under `fuzz/regressions/<target>/`, so a bug the fuzzer found stays fixed.
#[test]
fn regressions() {
	let root = Path::new("fuzz/regressions");
	if !root.try_exists().unwrap() {
		return;
	}
	for dir in root.read_dir().unwrap() {
		let dir = dir.unwrap();
		let target = match dir.file_name().to_str().unwrap() {
			"flv_demux" => flv_demux,
			"flv_media" => flv_media,
			"flv_script" => flv_script,
			name => panic!("unknown target {name}"),
		};
		for file in dir.path().read_dir().unwrap() {
			let path = file.unwrap().path();
			println!("replaying {}", path.display());
			target(&std::fs::read(path).unwrap());
		}
	}
}
