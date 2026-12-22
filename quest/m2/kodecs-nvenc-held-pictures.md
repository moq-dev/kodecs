# [M] Delete NVENC's held-picture path

## Goal

`kodecs-nvenc` returns every encoded picture from the call that submitted it, and
its public API no longer says a picture may be held. A driver that asks for more
input anyway gets an error, with its buffers kept alive until the session closes.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Delete it (rejected: keeping it for lookahead and B pictures). Sessions
  already refuse both (`held_output_reason` in `safe/encoder.rs`), because the
  session cannot return a held output. moq-video treats the `Ok(None)` result as
  an error.

Remove `HeldPicture`, `HeldInput`, `HeldMapping`, and the `hold` methods in
`safe/buffer.rs`, and the `Ok(None)` path in `safe/session.rs`. The driver may
still write to buffers after it asks for more input, so on that error keep the
existing `abandon` behavior rather than freeing them, and end the session.

Update the mock-driver tests to cover that path, run Miri, and run `just nvidia`.
This breaks the public API, so it lands with a `!` title.

## Hosts

- linux - `just nvidia` needs an NVIDIA GPU

## Related

- [Move the NVDEC decoder here](/quest/m2/kodecs-nvenc-decoder.md) - also adds to `safe`
