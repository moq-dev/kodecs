/// A long-form section around `body`, with a bitwise CRC independent of the library's table.
pub fn section(table: u8, extension: u16, version: u8, number: u8, last: u8, body: &[u8]) -> Vec<u8> {
	let length = body.len() + 9;
	let mut out = vec![table, 0xb0 | (length >> 8) as u8, length as u8];
	out.extend(extension.to_be_bytes());
	out.extend([0xc1 | version << 1, number, last]);
	out.extend(body);
	let mut crc = u32::MAX;
	for &byte in &out {
		crc ^= u32::from(byte) << 24;
		for _ in 0..8 {
			crc = if crc & 0x8000_0000 == 0 {
				crc << 1
			} else {
				(crc << 1) ^ 0x04c1_1db7
			};
		}
	}
	out.extend(crc.to_be_bytes());
	out
}
