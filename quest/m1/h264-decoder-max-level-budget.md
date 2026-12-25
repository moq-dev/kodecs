# [S] Enforce Config::max_level NAL budget from byte 0 in kodecs-h264 Decoder

## Goal

Make `kodecs_h264::Decoder`'s `Config::max_level` enforce its level-derived NAL byte budget before any SPS arrives, after corrupt-SPS eviction, on skipped SVC/MVC/3D-AVC extension NAL units, and on SEI NAL units; eliminate duplicate SEI RBSP unescaping; and prevent 32-bit/`wasm32` arithmetic overflow in `sei::number` — non-breaking and keeping all Verus proofs green.

Non-goals: changing `kodecs-h264`'s public API (`m2/kodecs-h264-api-spike.md`), changing `Parser`'s standalone public contract, or expanding the Verus proof surface beyond `AGENTS.md`.

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` audit):

- ✅ Initialize `Decoder`'s `Parser` and extension/SEI NAL limits directly from `config.max_level` via `Limits::new` (relying on `Parser::framing_budget()`'s verified `r <= self.initial_max_bytes` postcondition so rejected over-level SPSes still yield `Error::MaxLevel` on dependent slices without raising the byte budget above `config.max_level`), drop duplicate SEI unescaping, and use checked arithmetic in `sei::number` (rejected: leaving `Parser::new(MAX_NAL_BYTES)` at 150 MB before SPS; dropping rejected over-level SPS storage, which would misreport dependent slices as `Error::Missing` or use a stale prior SPS).

Root causes:

1. `kodecs-h264/src/decode/decoder.rs:23,435-443`: `Decoder::with_config(config)` initializes `Parser::new(MAX_NAL_BYTES)` (`800_000 * 1500 / 8 = 150_000_000` bytes = 150 MB, Level 6.2 High per Table A-1 / `syntax/sps.rs:274,285`) regardless of `config.max_level`. Until an SPS is parsed, or whenever a malformed SPS evicts the only stored SPS (`syntax/parser.rs:166-175,267-281`), `parser.max_nal_bytes()` is 150,000,000 bytes (peaking near 300 MB across `Incoming::Whole` + `unescape`).
2. `kodecs-h264/src/decode/decoder.rs:560-563,590-591`: SVC/MVC/3D-AVC extension NAL units (`extension(first)`) unconditionally check against `MAX_NAL_BYTES` (150 MB) instead of the `config.max_level` ceiling.
3. `kodecs-h264/src/decode/decoder.rs:593-602` & `syntax/parser.rs:202`: `self.parser.parse(nal)?` already unescapes SEI payloads and discards the RBSP; `Decoder::whole` then calls `unescape(Nalu::new(nal, MAX_NAL_BYTES)?.payload, MAX_NAL_BYTES)?` a second time, doubling work/peak allocation and bypassing `self.parser.max_nal_bytes()`.
4. `kodecs-h264/src/decode/sei.rs:29-34`: `run * 255 + usize::from(last)` overflows `usize` on 32-bit / `wasm32` targets for a ~16.8 MB run of `0xff` bytes (reachable under Level 5.1+ budgets).

Implementation:

1. **Derive `Decoder`'s initial NAL budget from `config.max_level`** (`kodecs-h264/src/decode/decoder.rs`):
   - Compute `max_nal_bytes_for_level(config.max_level)` using `Limits::new(Profile::High, false, level)` (using High profile's `cpbBrNalFactor = 1500`, the largest factor among in-scope progressive 8-bit 4:2:0 profiles, handling `Level::L1B` and falling back to `MAX_NAL_BYTES` for unlisted `level_idc` values to match `level_order()` at `decoder.rs:1273-1275`).
   - Pass that ceiling to `Parser::new(budget)` in `Decoder::with_config` (instead of overwriting `config` after `Self::new()`). Because `Parser::framing_budget()` guarantees `r <= self.initial_max_bytes` (`syntax/parser.rs:267,279`), pre-SPS framing, post-eviction fallback, and rejected over-level SPS storage are all strictly capped at `config.max_level`'s budget while preserving `Error::MaxLevel` on slices naming a replaced SPS id.
   - Enforce that same `config.max_level` ceiling (instead of `MAX_NAL_BYTES`) on `extension(first)` units in `Decoder::receive` (`:560`) and `Decoder::whole` (`:590`).
2. **Unescape SEI once under the active parser budget** (`kodecs-h264/src/decode/decoder.rs:593-603`):
   - Handle `NaluType::Sei` directly in `Decoder::whole` using `self.parser.max_nal_bytes()` (validate header via `Nalu::new(nal, budget)?`, unescape once via `unescape(..., budget)?`, and feed the RBSP to `sei::recovers`), avoiding the redundant `parser.parse` unescape and `MAX_NAL_BYTES` bypass.
3. **Checked arithmetic in `sei::number`** (`kodecs-h264/src/decode/sei.rs:29-34`):
   - Replace `Some(run * 255 + usize::from(last))` with `run.checked_mul(255)?.checked_add(usize::from(last))` so overflowing `0xff` runs cleanly return `None` (treated by `sei::recovers` as `false`).
4. **Verification**:
   - Add unit tests verifying `Decoder::with_config(Level::L3_1)` rejects oversized NALs with `Error::Budget` before any SPS arrives, after corrupt-SPS eviction, on extension NAL units, and on SEI units; verifies an over-level SPS still returns `Error::MaxLevel` without raising the budget past `config.max_level`; and tests `sei::number` overflow handling.
   - Run `nix develop --command just ci` (including Verus `just verify` on Linux).

## Hosts

- linux - Verus proofs (`just verify`) run on Linux

## Related

- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - orthogonal breaking `kodecs-h264` API spike
- [Zero-alloc H.264 slice headers & VA-API single-scan](/quest/m1/h264-streaming-slice-header.md) - orthogonal slice-header streaming work
