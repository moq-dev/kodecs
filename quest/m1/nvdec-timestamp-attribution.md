# [XS] Clear stale NVDEC timestamp slots across sequence changes, flushes, and unpaired second fields

## Goal

Prevent `kodecs_nvenc::decode::Decoder` from reusing stale per-slot timestamps across sequence changes, flushes, or unpaired interlaced second fields, and avoid stamping any flushed AV1 picture with a leftover previous-call timestamp while keeping AV1 `show_existing_frame` timestamps intact — strictly non-breaking with zero public API changes.

Non-goals: changing AV1 normal/hidden-alt-ref `decode()` timestamp semantics (`av1_shows_a_picture_at_the_showing_access_unit` in `kodecs-nvenc/src/decode/test.rs:85-100` is correct with `ulMaxDisplayDelay = 0`), resurrecting left/top crop SPS parsing (dropped with [#484](https://github.com/moq-dev/kodecs/issues/484) in [moq-dev/kodecs#562](https://github.com/moq-dev/kodecs/pull/562)), changing documented even-dimension NV12 rounding on odd unscaled crops (`kodecs-nvenc/src/decode.rs:121-123`), or async copy-out rings ([Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit; revised after Round 1 review):

- ✅ Replace `self.timestamps: Vec<u64>` with clearable `Vec<Option<u64>>`, populate unset slots on unpaired `second_field != 0`, and preserve `Codec::Av1`'s current-AU timestamp during `decode()` while clearing `current_timestamp` on `flush()` (`begin(None)`) so no stale timestamp ever leaks (rejected: overwriting `Codec::Av1`'s `decode()` timestamp path, which would break `av1_shows_a_picture_at_the_showing_access_unit`).

Culprit: [moq-dev/kodecs#472](https://github.com/moq-dev/kodecs/pull/472) (`a784765f`).

Root cause (`kodecs-nvenc/src/decode/state.rs:88-93, 119-174, 193-221`):

- `self.timestamps` is `Vec<u64>` and is never cleared on `sequence()` (`:119-174`) or `flush()`. Because `State::decode` (`:193-201`) skips writing `self.timestamps[index]` whenever `second_field != 0`, an unpaired second field arriving after packet loss, a mid-stream join, a sequence change, or a flush silently inherits whatever stale timestamp previously occupied DPB slot `index` (or `0` for an untouched slot before `resize`).
- Similarly, `begin(None)` during `flush()` (`:88-93`) leaves `self.timestamp` holding the last packet's timestamp rather than `None`; if CUVID ever fires `display()` during `flush()` for AV1, `Codec::Av1 => self.timestamp` would return that leftover value instead of the slot's recorded timestamp.

Changes:

1. **Clearable per-slot `Option<u64>` timestamps and `Option<u64>` current-call timestamp (`kodecs-nvenc/src/decode/state.rs`)**:
   - Change `self.timestamp: u64` to `self.current_timestamp: Option<u64>` (set to `timestamp` in `begin(timestamp)`, so `flush()` sets it to `None`), and change `self.timestamps: Vec<u64>` to `Vec<Option<u64>>`.
   - Clear `self.timestamps` in `sequence()` (when replacing/reconfiguring the active decoder after the parser has displayed all prior pictures) and after `flush()` completes.
   - In `State::decode`: when `second_field == 0` **or** `self.timestamps[index].is_none()`, write `self.timestamps[index] = self.current_timestamp` (keeping paired second fields on their first field's timestamp as `a_second_field_keeps_the_first_timestamp` asserts, while giving an unpaired second field its own timestamp instead of stale slot data).
   - In `State::display`:
     - On `Codec::Av1`: use `self.current_timestamp` when `Some(ts)` (preserving `av1_shows_a_picture_at_the_showing_access_unit` and `ulMaxDisplayDelay = 0` semantics), falling back to `self.timestamps.get(index).copied().flatten().ok_or_else(no_sequence)?` only when `self.current_timestamp` is `None` (`flush()`).
     - On non-AV1 codecs: read `self.timestamps.get(index).copied().flatten().ok_or_else(no_sequence)?`, failing loudly instead of returning a zeroed/stale timestamp on an undecoded slot.
2. **Verification**:
   - Add offline mock-driver unit tests in `kodecs-nvenc/src/decode/test.rs` covering: unpaired `second_field = true` arriving first (and after `sequence()` / `flush()` on a reused slot index) returning its own tag with zero stale leakage; paired `a_second_field_keeps_the_first_timestamp` and `av1_shows_a_picture_at_the_showing_access_unit` staying green; and `flush()` displaying a buffered AV1 slot returning its decode-slot tag rather than the last packet's tag.
   - Run `nix develop --command just ci` and `just miri` on Linux (and `just nvidia` on an NVIDIA host if available, noting any hardware gap in the PR).

## Related

- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - also edits `kodecs-nvenc/src/decode/state.rs` (`self.timestamps` index validation)
- [Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) - also edits `kodecs-nvenc/src/decode/state.rs`
- [Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - preserve clearable per-slot `Option<u64>` timestamp tracking
