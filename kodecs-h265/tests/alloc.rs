//! Parameter-set queries and common slice headers allocate nothing once parameter sets are loaded.

use kodecs_h265::{Nalu, ParseError, Parser, Point, SpsMetadata, Units};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
	static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
	static ALLOCATED_BYTES: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: Every request is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		ALLOCATIONS.with(|count| count.set(count.get().saturating_add(1)));
		ALLOCATED_BYTES.with(|bytes| bytes.set(bytes.get().saturating_add(layout.size())));
		// SAFETY: The caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: The pointer and layout came from System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn common_slice_header_does_not_allocate() {
	let bytes = include_bytes!("data/main_64x64_bframes_10f.h265");
	let mut parser = Parser::new(1 << 20);
	let mut units = Units::new(bytes);
	let slice = loop {
		let nalu = units.next(1 << 20).unwrap().unwrap();
		match nalu.kind() {
			32 => {
				parser.parse_vps(&nalu).unwrap();
			}
			33 => {
				parser.parse_sps(&nalu).unwrap();
			}
			34 => {
				parser.parse_pps(&nalu).unwrap();
			}
			_ if nalu.is_slice() => break nalu,
			_ => {}
		}
	};

	let before = ALLOCATIONS.with(Cell::get);
	for _ in 0..8 {
		parser.parse_slice(&slice).unwrap();
	}
	assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn parameter_set_queries_borrow_hrd_buffers() {
	let bytes = include_bytes!("data/main_200x130_wpp_slices_5f.h265");
	let mut parser = Parser::new(bytes.len());
	let mut units = Units::new(bytes);
	let mut metadata = None;
	let pps = loop {
		let nalu = units.next(bytes.len()).unwrap().unwrap();
		match nalu.kind() {
			33 => {
				parser.parse_sps(&nalu).unwrap();
				metadata = Some(SpsMetadata::parse(&nalu).unwrap());
			}
			34 => break parser.parse_pps(&nalu).unwrap(),
			_ => {}
		}
	};
	let pps = parser.pps(pps).unwrap();
	let sps = parser.sps(pps.seq_parameter_set_id).unwrap();
	let metadata = metadata.unwrap();
	let hrd = sps.vui.as_ref().unwrap().hrd.as_ref().unwrap();
	assert!(!hrd.sub_layers[0].as_ref().unwrap().nal.is_empty());

	let before = ALLOCATIONS.with(Cell::get);
	let rect = sps.visible_rectangle();
	assert_eq!(rect.max, Point { x: 200, y: 130 });
	assert_eq!(metadata.visible_rectangle(), rect);
	assert_eq!(sps.max_dpb_size(), 16);
	assert_eq!(pps.scaling_lists(&sps), None);
	assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

/// Appends a 128 KiB extension tail to a valid VPS or SPS NAL unit whose final bit before
/// `rbsp_trailing_bits` is `vps_extension_flag` or `sps_extension_present_flag` (`0`).
fn with_extension_tail(nal: &[u8], sps: bool, tail_bytes: usize) -> Vec<u8> {
	// Unescape RBSP bytes after the 2-byte NAL header.
	let mut rbsp = Vec::new();
	let payload = &nal[2..];
	let mut zeros = 0usize;
	for &byte in payload {
		if zeros >= 2 && byte == 3 {
			zeros = 0;
			continue;
		}
		rbsp.push(byte);
		zeros = if byte == 0 { zeros + 1 } else { 0 };
	}
	// Strip rbsp_trailing_bits (the final set bit and any zero padding after it) and the
	// preceding 0 extension-present flag.
	let mut bits = Vec::with_capacity(rbsp.len() * 8);
	for byte in rbsp {
		for shift in (0..8).rev() {
			bits.push((byte >> shift) & 1 != 0);
		}
	}
	while bits.last() == Some(&false) {
		bits.pop();
	}
	assert_eq!(bits.pop(), Some(true), "missing rbsp_stop_one_bit");
	assert_eq!(bits.pop(), Some(false), "expected extension flag to be 0");
	// Signal extension present (+ 4 zero extension flags + nonzero extension_4bits for SPS).
	bits.push(true);
	if sps {
		bits.extend([false, false, false, false, false, false, false, true]);
	}
	let mut rbsp_out = Vec::new();
	let mut byte = 0u8;
	let mut filled = 0u8;
	for bit in bits {
		byte = (byte << 1) | u8::from(bit);
		filled += 1;
		if filled == 8 {
			rbsp_out.push(byte);
			byte = 0;
			filled = 0;
		}
	}
	if filled != 0 {
		rbsp_out.push(byte << (8 - filled));
	}
	// Non-zero bytes need no emulation prevention; end with a stop bit.
	rbsp_out.resize(rbsp_out.len() + tail_bytes, 0x55);
	rbsp_out.push(0x80);
	let mut out = nal[..2].to_vec();
	let mut zeros = 0usize;
	for byte in rbsp_out {
		if zeros >= 2 && byte <= 3 {
			out.push(3);
			zeros = 0;
		}
		out.push(byte);
		zeros = if byte == 0 { zeros + 1 } else { 0 };
	}
	out
}

#[test]
fn cloned_parser_shares_pending_pps_and_discards_extension_tails() {
	let bytes = include_bytes!("data/main_64x64_bframes_10f.h265");
	let mut units = Units::new(bytes);
	let (mut vps_raw, mut sps_raw, mut pps_raw) = (None, None, None);
	while let Some(nalu) = units.next(bytes.len()).unwrap() {
		match nalu.kind() {
			32 => vps_raw = Some(nalu.data().to_vec()),
			33 => sps_raw = Some(nalu.data().to_vec()),
			34 => pps_raw = Some(nalu.data().to_vec()),
			_ => {}
		}
	}
	let tail = 128 * 1024;
	let big_vps = with_extension_tail(vps_raw.as_ref().unwrap(), false, tail);
	let big_sps = with_extension_tail(sps_raw.as_ref().unwrap(), true, tail);
	// Pending PPS id 1 waiting for SPS id 15 (ue(1) = 010, ue(15) = 000010000 -> 0100_0001 0000_... ).
	let mut big_pending_pps = vec![0x44, 0x01, 0x41, 0x0f];
	big_pending_pps.resize(big_pending_pps.len() + tail, 0x55);
	big_pending_pps.push(0x80);

	let max = 1 << 20;
	let mut parser = Parser::new(max);
	assert_eq!(parser.parse_vps(&Nalu::new(&big_vps, max).unwrap()).unwrap(), 0);
	assert_eq!(parser.parse_sps(&Nalu::new(&big_sps, max).unwrap()).unwrap(), 0);
	assert_eq!(parser.parse_pps(&Nalu::new(&big_pending_pps, max).unwrap()).unwrap(), 1);
	assert!(parser.pps(1).is_none());

	let vps0 = parser.vps(0).unwrap();
	let small_vps = Nalu::new(vps_raw.as_ref().unwrap(), max).unwrap();
	let small_pps = Nalu::new(pps_raw.as_ref().unwrap(), max).unwrap();
	// Mutating a PPS on a cloned parser must not reparse stored VPSs or copy pending payloads.
	let mut clone_pps = parser.clone();
	let before = ALLOCATED_BYTES.with(Cell::get);
	assert_eq!(clone_pps.parse_pps(&small_pps).unwrap(), 0);
	let allocated_pps = ALLOCATED_BYTES.with(Cell::get) - before;
	assert!(
		allocated_pps < 32 * 1024,
		"mutating a cloned Parser allocated {allocated_pps} bytes"
	);
	assert!(std::sync::Arc::ptr_eq(&vps0, &clone_pps.vps(0).unwrap()));

	let mut clone = parser.clone();
	let before = ALLOCATED_BYTES.with(Cell::get);
	assert_eq!(clone.parse_vps(&small_vps).unwrap(), 0);
	let allocated = ALLOCATED_BYTES.with(Cell::get) - before;
	assert!(
		allocated < 32 * 1024,
		"mutating a cloned Parser allocated {allocated} bytes (retained extension tail or copied pending PPS)"
	);
	assert!(clone.vps(0).is_some());
	assert!(clone.sps(0).is_some());
	assert!(parser.vps(0).unwrap().extension_flag);
	assert!(!clone.vps(0).unwrap().extension_flag);
}

#[test]
fn rejected_nalu_on_cloned_parser_does_not_detach() {
	let bytes = include_bytes!("data/main_64x64_bframes_10f.h265");
	let mut units = Units::new(bytes);
	let (mut vps_raw, mut sps_raw, mut pps_raw) = (None, None, None);
	while let Some(nalu) = units.next(bytes.len()).unwrap() {
		match nalu.kind() {
			32 => vps_raw = Some(nalu.data().to_vec()),
			33 => sps_raw = Some(nalu.data().to_vec()),
			34 => pps_raw = Some(nalu.data().to_vec()),
			_ => {}
		}
	}
	let vps = Nalu::new(vps_raw.as_ref().unwrap(), 1 << 20).unwrap();
	let sps = Nalu::new(sps_raw.as_ref().unwrap(), 1 << 20).unwrap();
	let pps = Nalu::new(pps_raw.as_ref().unwrap(), 1 << 20).unwrap();
	let mut enh_sps_bytes = sps_raw.as_ref().unwrap().clone();
	enh_sps_bytes[1] |= 0x08; // nuh_layer_id = 1
	let enh_sps = Nalu::new(&enh_sps_bytes, 1 << 20).unwrap();

	let mut parser = Parser::new(1 << 20);
	parser.parse_vps(&vps).unwrap();
	parser.parse_sps(&sps).unwrap();
	parser.parse_pps(&pps).unwrap();

	let mut clone = parser.clone();
	let before = ALLOCATIONS.with(Cell::get);
	assert_eq!(clone.parse_vps(&sps), Err(ParseError::NalType(33)));
	assert_eq!(clone.parse_sps(&pps), Err(ParseError::NalType(34)));
	assert_eq!(clone.parse_pps(&vps), Err(ParseError::NalType(32)));
	assert!(matches!(clone.parse_sps(&enh_sps), Err(ParseError::Unsupported(_))));
	assert_eq!(ALLOCATIONS.with(Cell::get), before);

	let tiny = Parser::new(4);
	let mut tiny_clone = tiny.clone();
	let before = ALLOCATIONS.with(Cell::get);
	assert_eq!(tiny_clone.parse_vps(&vps), Err(ParseError::Budget));
	assert_eq!(tiny_clone.parse_sps(&sps), Err(ParseError::Budget));
	assert_eq!(tiny_clone.parse_pps(&pps), Err(ParseError::Budget));
	assert_eq!(ALLOCATIONS.with(Cell::get), before);
}
