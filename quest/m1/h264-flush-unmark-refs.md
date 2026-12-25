# [XS] Clear DPB references and sequence order state in kodecs-h264 Decoder::flush

## Goal

Have `kodecs_h264::Decoder::flush()` forget all remaining DPB reference pictures and reset stream order/join state after draining pending output, so flushing ends the stream cleanly instead of clearing `last_output_poc` while leaving active references in the DPB — non-breaking and keeping Verus proofs and ITU conformance intact.

Non-goals: changing `Decoder::flush`'s return type or adding typed abandoned-tag reporting (owned by [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit):

- ✅ Call `self.dpb.clear()` after `self.dpb.flush(&mut out)` and reset stream order/join/loss state in `Decoder::flush()` in `m1` now, preserving Verus proofs without modifying `Dpb::flush`'s verified signature (rejected: leaving `flush()` half-reset with stale references and cleared `last_output_poc`).

Culprit: [moq-dev/kodecs#179](https://github.com/moq-dev/kodecs/pull/179) (`2aa86651`).

Root cause (`kodecs-h264/src/decode/decoder.rs:472-485`, `kodecs-h264/src/decode/refs.rs:1138-1155`):

- `Decoder::flush()` documents that it *"Ends the stream, releasing every picture held for output"*, and `Dpb::flush()` documents *"Outputs every frame waiting, in order, and forgets the rest"*. At IDR/join (`decoder.rs:982-984`), the decoder calls `self.dpb.flush(&mut out)` followed by `self.dpb.clear()`. In `Decoder::flush()` (`decoder.rs:478`), however, `self.dpb.clear()` is omitted: `Dpb::flush()` bumps waiting output and clears `last_output_poc = None`, while keeping every `reference == true` frame alive in `dpb.frames`.
- Feeding non-IDR slices after `flush()` therefore either bypasses `Dpb::late()` (silently outputting a late B-frame out of order with `Ok(())` instead of `Error::Order`) or silently predicts against stale references from the ended stream.

Changes:

1. **Clear DPB and sequence order state in `Decoder::flush()` (`kodecs-h264/src/decode/decoder.rs:472-485`)**:
   - After `self.dpb.flush(&mut out); self.out.extend(out);`, call `self.dpb.clear()` and reset `self.active = None`, `self.order = Order::default()`, `self.joined = None`, `self.lost = false`, and `self.recovery = false` (keeping parsed SPS/PPS in `self.parser` so a subsequent stream/IDR using already-sent parameter sets still decodes cleanly, matching `kodecs-vaapi/src/decode.rs:547`).
   - Also align `Dpb::flush`'s doc comment (`refs.rs:1138-1139`) to state accurately that callers clear/unmark references when ending a sequence (or verify whether `Dpb::flush` itself should call `unmark_all()` cleanly under Verus).
2. **Verification**:
   - Add regression tests in `kodecs-h264/tests/order.rs` (or `recovery.rs`) asserting that after decoding an IDR + reference P-frame and calling `flush()`, feeding a non-IDR P-frame or late B-frame fails with `Error::Reference` (never silently outputting out of order or predicting from pre-flush references), while feeding a fresh IDR succeeds.
   - Run `nix develop --command just ci` on Linux (including `just verify` Verus proofs and `kodecs-h264-harness` conformance/order tests).

## Hosts

- linux - Verus (`just verify`) runs on Linux only

## Related

- [Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle](/quest/m2/rattle-port/kodecs-h264.md) - must preserve `Decoder::flush()` reference clearing in Rattle
- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - builds on `Decoder::flush()`
