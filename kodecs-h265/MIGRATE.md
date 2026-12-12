# Migrating kodecs-h265

## kodecs-h265 0.2 -> 0.3

Every parse of a NAL unit takes a byte budget, refusing a larger unit with `Error::Budget`
before reading it:

- `Nalu::new(nal)` and `Nalu::next(cursor)` become `Nalu::new(nal, max_bytes)` and
  `Nalu::next(cursor, max_bytes)`. `Nalu::next` scans at most the budget plus a start code
  for the end of a unit, then moves the cursor to the end.
- `Vps::parse(nal)`, `Sps::parse(nal)`, and `Sps::parse_without_vui(nal)` take `max_bytes`
  after `nal`.
- `Parser::default()` becomes `Parser::new(max_bytes)`, and `Parser::max_nal_bytes` returns it.

Pass the largest unit your input can hold, such as the access unit size your transport
bounds; Level 6.2 High tier's CPB, 110,000,000 bytes for Main and Main 10, bounds any
conforming access unit.

An SPS whose picture holds more luma samples than its level's `MaxLumaPs`, or is wider or
taller than `Sqrt(MaxLumaPs * 8)` (A.4.1), is now `Error::Level`; an unknown level takes
Level 6.2's limits.
