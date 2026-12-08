# [M] Fix kodecs-vaapi soundness, leaks, and add an offline VaApi mock

## Goal

Close `kodecs-vaapi`'s memory-safety, leak, and symbol-loading bugs, stop
pulling its dependencies off Linux, and add an internal `VaApi` trait so its
state machine, drop paths, and error handling are unit-tested offline in
`just ci`.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Allow breaking 0.x public API fixes where soundness requires them
  (rejected: keep unsafe public APIs intact).
- ✅ Run offline `VaApi` mock unit tests in `just ci` (rejected: Nightly-only).

Implementation:

- **Soundness fixes**:
  - Fix Stacked Borrows UB in `kodecs-vaapi/src/buffer/proc_pipeline.rs`:
    `ProcPipelineParameterBuffer::new` stores raw pointers derived from
    `Box::as_deref()` into `c_params` and then moves `slf`. Populate `c_params`
    lazily in `inner_mut(&mut self)` or hold owned allocations via raw pointers.
  - Change `MappedCodedBuffer::new` (`kodecs-vaapi/src/buffer.rs`) to take
    `&'p mut EncCodedBuffer` so a buffer cannot be mapped twice and unmapped
    while `&[u8]` slices remain live.
  - Remove `AsMut<D> for Surface<D>` (`kodecs-vaapi/src/surface.rs`) so safe
    callers cannot replace or close a `DmaBuf`'s `OwnedFd` while the VA surface
    still references it.
- **Symbol loading, leaks, and bounds**:
  - Pass `--dynamic-link-require-all` in `kodecs-vaapi/bindgen.sh` (or return a
    typed error for optional symbols) so missing `libva` symbols fail at load
    instead of panicking at call time, and replace `&'static str` load errors
    with a typed `LoadError` that includes `libloading`'s `Error::source`
    detail in its message while keeping `libloading` out of the public API (as
    `kodecs-alsa/src/loader.rs` does).
  - Call `vaTerminate(display)` when `vaInitialize` fails in
    `kodecs-vaapi/src/display.rs` so probing non-VA-API render nodes does not
    leak `VADisplayContext`.
  - Add checked arithmetic in `decode::copy_plane`, `encode::coded_size`, and
    slice-length casts to `i32`/`u32`; add `USAGE_HINT_EXPORT` to the decoder
    surface pool in `kodecs-vaapi/src/decode.rs`; restore `self.input` on
    unwind in `kodecs-vaapi/src/encode.rs`; avoid panicking on non-UTF-8
    `vaErrorStr` in `Display for VaError`; replace per-frame temporary `Vec`
    conversions in `buffer/h264.rs` and `buffer/hevc.rs` with `[..]::map`.
  - Move Linux-only `[dependencies]` in `kodecs-vaapi/Cargo.toml` under
    `[target.'cfg(target_os = "linux")'.dependencies]`.
- **Offline `VaApi` mock**:
  - Introduce an internal `VaApi` trait (mirroring `kodecs-nvenc`'s fake-vtable
    seam) defaulting to `&'static bindings::Va`.
  - Add offline `just ci` unit tests verifying `vaInitialize`-failure
    termination, `MappedCodedBuffer` multi-segment reads, `Surface`/`Pool`/
    `Buffer` drop and error paths, `copy_plane` overflow rejection, and
    `ProcPipelineParameterBuffer` pointer validity.

## Hosts

- linux - VA-API is Linux-only
