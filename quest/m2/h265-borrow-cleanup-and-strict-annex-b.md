# [S] Retire kodecs-h265 by-value Sps/Pps shims, report damaged Units, and tighten proofs

## Goal

Finish the `kodecs-h265` post-`#1055` cleanups that depend on `#1053`
(`h265-decoder-pooling-and-size-budgets`), `#1065` (`h26x-level-and-builder-dedup`),
and `#1056` (`kodecs-mediacodec-core`) landing first:
1. **Retire all 6 remaining by-value `Sps`/`Pps` shims**: now that `#1055`
   proved `&Sps`/`&Pps` cross `mir2rs` cleanly, change `sps::dpb_sequence`
   (`sps.rt:975`), `decode::scope::check_scope` (`decode/scope.rt:128`),
   `decode::slice::start_picture` (`decode/slice.rt:20`),
   `start_reconstruction` (`decode.rs:138`), and `#1053`'s two per-picture
   `restart(sps.clone(), pps.clone())` calls to borrow `&Sps`/`&Pps`, deleting
   every per-picture `sps.clone()`/`pps.clone()` and tightening
   `check_scope`/`dpb_sequence` to `no_more` in `specs/Allows.antt`.
2. **Make `kodecs_h265::Units` report damaged units directly (closing `#1012`)**:
   instead of adding a second strict iterator beside the lossy one, evolve
   `Units` so each damaged/empty/forbidden-bit NAL yields an error item while
   remaining usable (letting callers choose to refuse or skip). Delete
   `kodecs-mediafoundation`'s duplicate `h265_units` wrapper and fix
   `kodecs-mediacodec`'s silent malformed-NAL passthrough (which `#1056` keeps).
3. **Tighten proofs and lint hygiene**:
   - Prove prefix contiguity in `HrdWithin` (`specs/Lib.antt:47-50`,
     `i <= max_sub_layers_minus1 <-> sub_layers[i].is_some()`).
   - Unify `Sps::visible_rectangle` (`sps.rt:772`) and
     `SpsMetadata::visible_rectangle` (`sps.rt:835`) so both derive
     `chroma_array_type` consistently and prove `min.x < max.x && min.y < max.y`
     under `SpsWithin`.
   - Scope `mir2rs`'s `clippy::allow_attributes` suppression in
     `kodecs-h265/src/lib.rs:24-28` to the generated module include only, and
     convert bare `#[allow(clippy::large_enum_variant)]` at `parser.rs:15` to
     `#[expect(..., reason = "...")]`.

Non-goals: zero-alloc `Sps::peek_id` or deleting `Vui::hrd_parameters` (owned
by [h265-zero-alloc-peek-id-and-drop-hrd-parameters](/quest/m1/h265-zero-alloc-peek-id-and-drop-hrd-parameters.md));
or porting the full `Decoder`/`Parser`/builder shells (owned by
[kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md)).

## Plan

Decided 2027-01-02 (orchestrator, `/quest-plan` audit of `#1055` and `#1012`):

- ✅ **Evolve `kodecs_h265::Units` to yield damaged-unit errors while staying
  usable rather than shipping a second strict iterator beside a lossy one**
  (rejected: maintaining two parallel Annex B iterators in `kodecs-h265` and
  keeping per-crate `h265_units` wrappers in `mediafoundation`/`mediacodec`).

1. **Borrow `&Sps`/`&Pps` across all 6 remaining `mir2rs` entry points**:
   - Update `dpb_sequence`, `check_scope`, `start_picture`,
     `start_reconstruction`, and `#1053`'s two `restart` entry points to take
     `&Sps` / `&Pps` and remove per-picture `.clone()` calls in `dpb.rs` and
     `decode*.rs`.
   - Tighten `kodecs-h265/specs/Allows.antt` (`check_scope`, `dpb_sequence` ->
     `no_more`).
2. **Make `Units` report damaged units (`#1012`) and adopt across hardware crates**:
   - Update `kodecs-h265`'s Annex B `Units` iterator (proven in Rattle) to
     report malformed/forbidden-bit NAL headers as `Err` items while advancing
     cleanly (skipping empty units between back-to-back start codes, matching
     `kodecs-h264/src/parser.rt:199` and `decode/decoder.rs:521`, or flagging
     empty units strictly only where framing callers reject zero-length slices).
   - Define and test the exact behavior of `kodecs-h265`'s internal callers
     (`Decoder` at `src/decode/decoder.rs:379` and `Parser::next` at
     `src/parser.rs:177`):
     - `Parser::next` propagates the malformed-header `Err` to its caller.
     - `Decoder` records the malformed-header `Err` and **continues** scanning
       the rest of the access unit (matching `kodecs-h264` and its own
       documented promise so later parameter sets still count, instead of
       breaking out of the loop early at `decode/decoder.rs:384`), returning
       the recorded error for the access unit.
     - Add explicit regression tests for both `Decoder` and `Parser::next`
       receiving (a) back-to-back start codes (empty unit) and (b) a
       forbidden-bit/truncated-header NAL preceding parameter sets and slices,
       and note the behavior change in `kodecs-h265/MIGRATE.md`.
   - Delete `kodecs-mediafoundation`'s duplicate `h265_units` wrapper and
     update `kodecs-mediacodec` (`state.rs` / `.rt`) to refuse damaged H.264
     and H.265 NALs instead of copying them verbatim into keyframe payloads.
3. **Tighten `HrdWithin`, `visible_rectangle`, and `lib.rs` clippy scope**:
   - Add prefix contiguity to `HrdWithin` (`specs/Lib.antt`), align
     `Sps::visible_rectangle` with `SpsMetadata::visible_rectangle` + prove
     `min < max` under `SpsWithin`, and restrict `lib.rs:24-28`'s `#![expect]`
     to the generated module include.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records.
   - Run `nix develop --command just ci`, `just reference`, `just miri
     kodecs-h265 kodecs-mediafoundation kodecs-mediacodec`, and
     `just rattle-package kodecs-h265 kodecs-mediafoundation kodecs-mediacodec`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just reference`, `just miri`, and `just rattle-package`.

## Required

- [h265-zero-alloc-peek-id-and-drop-hrd-parameters](/quest/m1/h265-zero-alloc-peek-id-and-drop-hrd-parameters.md) - removes `Vui::hrd_parameters` and fixes zero-alloc `peek_id` first
- [h265-decoder-pooling-and-size-budgets](/quest/m2/h265-decoder-pooling-and-size-budgets.md) - lands `#1053` decoder pooling and its `restart` entry points first
- [h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md) - lands `#1065` H.265 syntax/builder additions first
- [kodecs-mediacodec-core](/quest/m2/hw-portable-cores/kodecs-mediacodec-core.md) - lands `#1056` MediaCodec Rattle core before fixing its Annex B skip

## Closes

- [#1012](https://github.com/moq-dev/kodecs/issues/1012)

## Related

- [kodecs-h265-decoder-and-builders](/quest/m2/shrink-rust-shells/kodecs-h265-decoder-and-builders.md) - benefits from borrowed `&Sps`/`&Pps` and clean `Units`
