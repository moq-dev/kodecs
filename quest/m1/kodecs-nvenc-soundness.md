# [S] Fix kodecs-nvenc soundness, buffer leaks, and reconfigure drift

## Goal

Close `kodecs-nvenc`'s NULL-pointer, `NVENCSTATUS` enum-UB, buffer-leak, and
rate-reconfigure bugs, making `BufferLock::write_rows` safe and preserving
`dlerror()` on loader failures.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Allow breaking 0.x public API fixes where soundness requires them
  (rejected: keep `NVENCSTATUS` as a Rust enum in `sys` and `write_rows` as
  `unsafe`).

Implementation:

- **`Buffer::lock` and safe `write_rows`**: check `params.bufferDataPtr.is_null()`
  in `Buffer::lock` (`kodecs-nvenc/src/safe/buffer.rs`, matching
  `Bitstream::lock`). Store format/height (and allocation size/pitch) on
  `Buffer` so `BufferLock::write_rows` bounds-checks the destination and
  becomes a safe `pub fn`; also avoid returning a stale unaligned width from
  `Buffer::pitch()` before the first lock.
- **`NVENCSTATUS` bindgen soundness**: regenerate `kodecs-nvenc/src/sys/` with
  `--newtype-enum` or `--constified-enum-module` for `NVENCSTATUS` so unknown
  driver status codes cannot cause enum UB through `sys`, and delete the 19
  function-pointer `transmute`s in `kodecs-nvenc/src/safe/api.rs`.
- **`NeedMoreInput` buffer ownership**: `NV_ENC_ERR_NEED_MORE_INPUT` means the
  driver accepted the input picture and needs more input before producing
  output. In `kodecs-nvenc/src/safe/session.rs`, do not wrap
  `NV_ENC_ERR_NEED_MORE_INPUT` inside `Ok(Submission)` where
  `Submission::finish()` fails `output.lock()` and abandons buffers, and do not
  hand either buffer back to the caller prematurely; retain both buffers in the
  session until completion or confirmed teardown.
- **`Session::reconfigure` drift**: compute `vbvBufferSize` / `averageBitRate`
  from stored target parameters rather than rescaling already-truncated integer
  `config` fields on every retune call.
- **Loader cleanup**: store `Library` in a `OnceLock` beside the function table
  in `kodecs-nvenc/src/loader.rs` (instead of `Box::leak`) and include
  `libloading`'s `Error::source` detail in `LoadError`'s message while keeping
  `libloading` out of the public API (as `kodecs-alsa/src/loader.rs` does).
- Cover each fix with offline mocked-vtable tests in `just ci` (and check
  `just nvidia` if an NVIDIA host is available).

## Hosts

- linux - NVENC/NVDEC dynamic loading and bindgen layout target Linux
