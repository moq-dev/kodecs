# [M] Consolidate H.264 Table A-1 levels, scope checks, and zig-zag tables into kodecs-h264

## Goal

Make `kodecs-h264` the single source of truth for H.264 Table A-1 level lookup
and selection, decoder scope/profile helpers, and 4x4/8x8 zig-zag scan
tables—removing duplicated tables and scope drift across `kodecs-h264`,
`kodecs-h264-harness`, and `kodecs-vaapi` while keeping `kodecs-vaapi`'s
documented 8-bit 4:2:0 `High10`/`High422P` decode and requiring
`constraint_set1_flag` (Main-profile conformance) for `Extended`.

Non-goals: unifying H.264 DPB and POC (tracked in
[H.264 DPB & POC unification spike](/quest/m2/h264-dpb-poc-unification-spike.md))
or editing hand-written `kodecs-h265` ahead of
[#539](https://github.com/moq-dev/kodecs/issues/539) (H.265 PCM bounds are
tracked upstream in [kixel-ai/rattle2#299](https://github.com/kixel-ai/rattle2/issues/299)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` code/docs/TCB audit):

- ✅ Split shared Table A-1, scope, and zig-zag consolidation into this `m1`
  quest and evaluate DPB/POC unification separately as an `m2` spike (rejected:
  bundling everything into one brainstorm; dropping DPB unification).
- ✅ Keep `kodecs-vaapi`'s documented 8-bit 4:2:0 `High10`/`High422P` decode
  (`decode.rs:1525-1527,1578`), tighten `Profile::Extended` in `kodecs-vaapi`
  to require `constraint_set1_flag` (`constraint_flags & 0x40 != 0`, Main
  conformance matching `VAProfileH264Main`, while `kodecs-h264`'s parser
  already refuses slice groups and data partitions B/C), and update
  `kodecs-vaapi`'s `SCOPE` string to match (rejected: rejecting 8-bit
  `High10`/`High422P` in `kodecs-vaapi`; requiring both `constraint_set0_flag`
  and `constraint_set1_flag` in `kodecs-vaapi`; accepting unconstrained
  `Extended`).

Work:

1. **Single H.264 Table A-1 source (`kodecs-h264/src/syntax/sps.rs:247`, `kodecs-h264/src/encode/mod.rs:498`, `kodecs-vaapi/src/encode.rs:985`)**:
   - Expose full Verus-compatible Table A-1 rows from `kodecs-h264` syntax
     (`MaxMBPS`, `MaxFS`, `MaxDpbMbs`, `MaxBR`, `MinCR`, `max_fps` (`1/fR`),
     alongside `Limits::max_nal_bytes`) plus a reusable frame-size/rate level
     selector (supporting an optional floor such as `Level::L4` for VA-API and
     returning `Option<Level>` past `Level::L6_2`).
   - Replace the duplicated `LEVELS` tables in `kodecs-h264/src/encode/mod.rs`
     (keeping all `level()`, `set_rate()`, and `au_bits()` checks on `MaxBR`,
     `max_nal_bytes`, `max_fps`, and `MinCR` intact) and
     `kodecs-vaapi/src/encode.rs` with the shared table/helper.
2. **Shared decoder scope & profile helpers (`kodecs-h264/src/syntax/sps.rs:960`, `kodecs-h264/src/decode/decoder.rs:1303`, `kodecs-h264-harness/src/scope.rs:21`, `kodecs-vaapi/src/decode.rs:1206,1532,1572`)**:
   - Add shared profile-scope helpers on `Sps` (e.g., `Sps::is_constrained_baseline()`,
     `Sps::is_main_compatible()`, and a decoder-profile check for
     `kodecs-h264`) so `kodecs-h264/src/decode/decoder.rs` and
     `kodecs-h264-harness/src/scope.rs` stop duplicating `check_scope` and the
     `constraint_flags & 0xc0 == 0xc0` bitmask.
   - In `kodecs-vaapi/src/decode.rs`, gate `Profile::Extended` on
     `constraint_set1_flag` (`sps.is_main_compatible()`, refusing `Extended`
     streams without Main conformance), keep documented 8-bit 4:2:0
     `High10`/`High422P` decoding, and update `SCOPE` (`decode.rs:1206`) so it
     matches `probe` and `va_profile`. Add a unit test verifying `Extended`
     without `constraint_set1_flag` is rejected while Main-conforming
     `Extended` and 8-bit 4:2:0 `High10`/`High422P` remain accepted.
3. **Shared H.264 4x4 and 8x8 zig-zag scan tables (`kodecs-h264` -> `kodecs-vaapi/src/decode.rs:1697-1703`)**:
   - Expose `kodecs-h264`'s H.264 4x4 and 8x8 zig-zag scan tables (or scaling
     list raster-order helper) from syntax and delete the duplicated
     `ZIGZAG_4X4` / `ZIGZAG_8X8` tables in `kodecs-vaapi/src/decode.rs`.
4. **Verify**: run `nix develop --command just ci` (including `just verify` and
   `kodecs-h264-harness` conformance scope tests).

## Hosts

- linux - Verus proofs (`just verify`) and `kodecs-vaapi` run on Linux

## Related

- [H.264 DPB & POC unification spike](/quest/m2/h264-dpb-poc-unification-spike.md) - unifies DPB and POC on top of `kodecs-h264`
- [kixel-ai/rattle2#299](https://github.com/kixel-ai/rattle2/issues/299) - H.265 §7.4.3.2.1 PCM coding block size bounds ahead of [#539](https://github.com/moq-dev/kodecs/issues/539)
