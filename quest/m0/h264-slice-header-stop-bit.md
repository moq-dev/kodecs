# [S] Bound escaped H.264 slice header parsing at the RBSP stop bit

## Goal

Restore stop-bit-bounded escaped slice header parsing in `kodecs-h264` so
`Parser::{next, parse, parse_unit}` refuses slice payloads without a stop bit
with `Error::NoStopBit` and never reads the `rbsp_stop_one_bit` or trailing
zero/`cabac_zero_word` bytes as header syntax, matching `Decoder` and
`SliceHeader::pps_id` / `Parser::parse_slice` error-for-error on all
valid-escape inputs and making the `stream` fuzz target green on `main`.

Non-goals: changing `kodecs-h265`'s `BitReader::ebsp` slice-header path
(`kodecs-h265/src/parser.rt:74-103`), heap-unescaping full coded slice payloads
in `Parser`, or weakening the error-equality oracle in
`kodecs-h264/src/fuzz.rs:89-93`.

## Plan

Decided 2026-12-30 (triage, `/quest-import` of
[#909](https://github.com/moq-dev/kodecs/issues/909)):

- ✅ Add an escape-aware stop-bit constructor (`BitReader::ebsp_before_stop`) in
  zero-alloc `rattle/rbsp/src/bits.rt` and switch
  `kodecs-h264/src/parser.rt:parse_slice_unit` to it so escaped and unescaped
  slice header parsing agree error-for-error without allocating.
  - Rejected: relaxing the `kodecs-h264/src/fuzz.rs:89-93` assertion to compare
    only `is_err()` — masks real API divergence where `Parser::parse` can read
    the `rbsp_stop_one_bit` as a `pps_id` or `slice_type` bit and report
    `Missing`/`Range` instead of `Eof`/`NoStopBit`.
  - Rejected: dropping `BitReader::before_stop` from `SliceHeader::pps_id` /
    `SliceHeader::read` / `Decoder` — breaks `Decoder::decode_slice`'s
    incremental `Err(Error::Eof | Error::NoStopBit)` wait contract
    (`kodecs-h264/src/decode/decoder.rs:826-828`).
  - Rejected: heap-unescaping the prefix into a `Vec` in `parse_slice_unit` —
    reintroduces allocation on the zero-alloc header parsing path.

### Verified root cause

- Regression from PR `#766` (`230e74c9`, porting H.264 syntax to native
  Rattle). Pre-Rattle `230e74c9~1:kodecs-h264/src/syntax/header.rs:53-99`
  shared `HeaderReader::new` across both escaped and unescaped paths, trimming
  trailing `0x00` and escaped `0x00 0x00 0x03` (`cabac_zero_word`s) before
  returning `Err(Error::NoStopBit)` when nothing remained.
- On `main`, `Parser::parse_slice` (`kodecs-h264/src/parser.rt:252-263`),
  `SliceHeader::pps_id` / `SliceHeader::read`
  (`kodecs-h264/src/slice.rt:193-215`), and `Decoder::{slice_limit,
  decode_slice}` (`kodecs-h264/src/decode/decoder.rs:805-845`) all read through
  `BitReader::before_stop` (`rattle/rbsp/src/bits.rt:87-93`).
- Meanwhile `Parser::parse_slice_unit`
  (`kodecs-h264/src/parser.rt:217-249`) constructs `BitReader::ebsp`
  (`rattle/rbsp/src/bits.rt:49-84`) over `&nal.payload[..prefix]` (`prefix =
  nal.payload.len().min(4096)`), which never locates or strips the
  `rbsp_stop_one_bit` or trailing `0x00 0x00 0x03` bytes.
- Scheduled `Fuzz` run `52784016438` is actively red at
  `kodecs-h264/src/fuzz.rs:89` on both X64 (`left: Some(Eof)` vs `right:
  Some(NoStopBit)`, artifact `18255806524`) and ARM64 (`left: Some(Missing)` vs
  `right: Some(Eof)` on `00 00 01 45 b8` / Base64 `AAABRbg=`, artifact
  `18253973150`).

### Implementation steps

1. **Add `BitReader::ebsp_before_stop` in `rattle/rbsp/src/bits.rt`** (keeping
   `rattle/rbsp/specs/Allows.antt` `no_more` zero-alloc and leaving
   `BitReader::ebsp` untouched for `kodecs-h265/src/parser.rt:74-103`):
   - Coordinate with open PR `#851` if still open, which also edits
     `rattle/rbsp/src/bits.rt` (`finish_extension` and `ebsp` doc comment).
   - Take the full escaped slice payload plus `max_prefix: usize` (or cap
     scanning to `max_prefix` after locating the trailing stop byte):
     - Walk backward from `n = data.len()` skipping trailing `0x00` and
       trailing `0x00 0x00 0x03` (`cabac_zero_word` escape; in any valid EBSP
       a `03` immediately after `00 00` is always an emulation-prevention byte,
       never literal `03`, which must be encoded `00 00 03 03`).
     - If `n == 0`, return `Err(Error::NoStopBit)`.
     - Scan `&data[..n.min(max_prefix)]` with the same emulation-prevention
       validation as `BitReader::ebsp`.
     - If `n <= max_prefix` and `valid` holds, bound `end` strictly before the
       last set bit of the final logical byte (`8 * (logical - 1) +
       last_bit(last_byte)`), matching `BitReader::before_stop`; if `!valid`
       (e.g. `[0x00, 0x00, 0x02]` where a forbidden escape stopped the scan
       before reaching byte `n - 1`), preserve `valid = false` instead of
       reporting `NoStopBit` so `damaged_slice_escape_is_rejected` continues to
       return `Error::Range`.
     - If `n > max_prefix`, the stop bit lies strictly past `max_prefix`, so
       all `8 * logical` bits of `&data[..max_prefix]` precede the stop bit
       (preserving `a_large_slice_prefix_may_end_in_zero` without scanning a
       multi-megabyte coded slice body).
2. **Switch `kodecs-h264/src/parser.rt:parse_slice_unit` to
   `BitReader::ebsp_before_stop`**:
   - Replace both `BitReader::ebsp(&nal.payload[..prefix])` calls at
     `kodecs-h264/src/parser.rt:224,233` with
     `BitReader::ebsp_before_stop(nal.payload, 4096)?` (passing the full
     `nal.payload` so trailing zero/`cabac_zero_word` bytes past 4096 are
     accounted for accurately).
   - Delete the old `!reader.has_more() && !(prefix < nal.payload.len() && data_follows(...))`
     check at `kodecs-h264/src/parser.rt:239` (along with the now-dead
     `nal::data_follows` at `kodecs-h264/src/nal.rt:235` and
     `kodecs-h264/proofs/Nal.antt`): deleting this check is **required**, not
     optional, because `BitReader::has_more` (`rattle/rbsp/src/bits.rt:343`)
     skips one bit assuming it is the stop bit and searches for a later set
     bit. Once `BitReader::ebsp_before_stop` bounds `end` strictly before the
     stop bit, keeping `has_more()` would misread real 1-bit slice data as a
     missing stop bit and keep `fuzz::stream` red. Leave
     `SliceHeader::read_from`'s `ensure(r.has_bits(), Error::Eof)?`
     (`kodecs-h264/src/slice.rt:305`) as the sole end-of-header check.
   - Keep `damaged_slice_escape_is_rejected` (`kodecs-h264/tests/syntax.rs:429`),
     `truncated_slice_has_no_macroblock_data` (`kodecs-h264/tests/syntax.rs:479`),
     and `a_large_slice_prefix_may_end_in_zero`
     (`kodecs-h264/src/syntax/parser/test.rs:196`) passing.
3. **Commit minimized regression vectors** under
   `kodecs-h264/fuzz/regressions/stream/` (replayed automatically by
   `kodecs-h264/src/fuzz.rs:482-496` in `just test`):
   - `00 00 01 01` (`Eof` vs `NoStopBit` on empty slice NAL),
   - `00 00 01 45 b8` (`Missing` vs `Eof` from Fuzz run `52784016438` ARM64),
   - `00 00 01 01 84 80` (`Range` vs `Eof` reading `slice_type` past stop bit),
   - `00 00 01 41 00 00 03` (escaped all-zero `cabac_zero_word` tail with no
     stop bit -> `NoStopBit`).
4. **Prove, validate, and record culprit**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records for
     `rattle/rbsp` and its dependents (`kodecs-aac`, `kodecs-h264`,
     `kodecs-h265`, plus `kodecs-mpegts`/`kodecs-rtsp` if `#851` landed
     first).
   - Run `nix develop --command just ci`,
     `nix develop --command just rattle-package`, and a bounded local
     `just fuzz stream -- -max_total_time=60` smoke run.
   - Record PR `#766` (`230e74c9`) via `quest pr caused-by` on the fix PR.

## Hosts

- linux - just rattle-prove regenerates committed MIR records

## Closes

- [#909](https://github.com/moq-dev/kodecs/issues/909)

## Related

- [#918](https://github.com/moq-dev/kodecs/issues/918) - live `report-run.sh` Fuzz tracker that auto-closes on green Fuzz
- [#919](https://github.com/moq-dev/kodecs/issues/919) - closed duplicate Fuzz alert
- [#851](https://github.com/moq-dev/kodecs/pull/851) - open PR editing `rattle/rbsp/src/bits.rt`
- [rbsp-and-mpegts-scanning-followup](/quest/m2/rattle-advanced-features/rbsp-and-mpegts-scanning-followup.md) - sibling quest for `#851`
