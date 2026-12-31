# [S] Run kodecs-mediafoundation hardware encoder tests across all GPUs

## Goal

Run every hardware encoder test in `kodecs-mediafoundation/tests/hardware.rs`
across all non-software GPUs via `devices()` and `Encoder::open_d3d11`, while
retaining explicit preferred-GPU `Encoder::open` + `Encoder::encode` memory-NV12
coverage and verifying that `Error::Unsupported` from `set_bitrate` keeps the
prior bitrate and continues encoding cleanly rather than failing or silently
skipping the GPU.

Non-goals: adding speculative mock-adapter harnesses, reversed-MFT fixtures,
absent-adapter fixtures, or acceptance-report generators (portable policy logic
is already tested unconditionally in `kodecs-mediafoundation/src/test.rs`);
changing `Decoder::open` (Microsoft's default-adapter MFT) to per-GPU
enumeration; or loosening `set_bitrate` error handling to accept
`Error::Windows`, `Error::Driver`, or `Error::Ended`.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-import` triage of
[#952](https://github.com/moq-dev/kodecs/issues/952)):

- ✅ Cover every non-software GPU via `devices()` + `Encoder::open_d3d11`, keep
  explicit preferred-GPU `Encoder::open` memory-NV12 coverage, and verify
  `Error::Unsupported` from `set_bitrate` leaves `applied()` unchanged and
  continues encoding cleanly without skipping the GPU (rejected: inline fix
  without Windows multi-GPU validation; speculative mock-adapter/reversed-MFT
  test matrices; blanket early-return skip on `Error::Unsupported`).

1. **Iterate every non-software GPU in hardware encoder tests**:
   - `kodecs-mediafoundation/tests/hardware.rs` currently has 21 ignored tests
     (plus 2 decoder tests in `kodecs-mediafoundation/src/mf/test.rs`, and
     `an_offered_output_type_is_accepted` there, which stops at the first encoder
     MFT that accepts and should check every one), and only
     `noisy` (`:369-403`) iterates `devices()` (`:305-343`) with
     `Encoder::open_d3d11` and `upload` (`:345-367`).
   - Convert `round_trip` (`:104-115`), `restart` (`:141-161`), `settings`
     (`:163-191`), `retune` (`:233-263`), and `raise` (`:267-288`) to iterate
     every `(name, device)` returned by `devices()`, opening each encoder with
     `Encoder::open_d3d11`, uploading input frames via `upload(&device, ...)`,
     and submitting via `encode_texture` (updating `hold` at `:216-230` or
     adding a texture-backed helper so `retune` and `raise` submit textures on
     each GPU). Include the adapter `name` in diagnostics and panic messages.
   - Keep `settings`'s refused-picture check (`:173-177`) exercising
     `Error::Invalid` on a mismatched texture size so the session-usability
     invariant stays covered on every GPU.
2. **Retain preferred-GPU `Encoder::open` memory-NV12 coverage**:
   - Switching the per-GPU encoder tests to `Encoder::open_d3d11` +
     `encode_texture` must not drop live-hardware coverage of `Encoder::open` +
     `Encoder::encode` (the CPU `Nv12Frame` upload path through
     `policy::pack_nv12` in `kodecs-mediafoundation/src/mf/encode.rs:212-224`).
   - Keep explicit preferred-GPU `Encoder::open` + `Encoder::encode` coverage
     alongside the per-GPU `open_d3d11` loop (for example, running the
     memory-NV12 round-trip on the preferred GPU in `round_trip` or a dedicated
     memory-input round-trip helper).
3. **Keep decoder-only and `transcode` tests scoped to their contracts**:
   - Leave decoder-only tests (`interlaced`, `separate_fields`, `garbage`, and
     `kodecs-mediafoundation/src/mf/test.rs`) on `Decoder::open` (Microsoft's
     default-adapter MFT, `kodecs-mediafoundation/src/mf/decode.rs:45-73`).
   - Leave `transcode` (`:118-137`) testing `Decoder::open` +
     `Encoder::open_d3d11(..., decoder.device())`, foreign-device rejection
     (`Error::Invalid`), and memory-input rejection on a texture encoder.
4. **Verify `Error::Unsupported` keeps prior bitrate and continues cleanly in
   `retune` and `raise`**:
   - In `retune` (`:233-263`), replace the hard `.unwrap()` at `:243` with a
     `match` against `let before = encoder.applied()`:
     - On `Ok(())`, keep all strict assertions:
       `(applied.mode, applied.bitrate) == (opened.mode, nz(rate))`,
       buffer scaling `[opened.buffer, scaled].contains(&applied.buffer)`,
       `hold(&mut encoder, span * SPAN)`, and the keyframe-insertion rules.
     - On `Err(Error::Unsupported(_))`, assert `encoder.applied() == before`
       (prior bitrate and buffer unchanged), log the adapter `name` and error,
       and still run `hold(&mut encoder, span * SPAN)` and final `flush()` to
       verify the session survives at the prior bitrate. Never early-return or
       skip the GPU, and reject `Error::Windows`, `Error::Driver`, and
       `Error::Ended`.
   - In `raise` (`:267-288`), keep the `Ok(())` / `Err(Error::Unsupported(_))` +
     `assert_eq!(encoder.applied(), before)` + `hold()` loop across
     `[1_000_000, 2_000_000]` plus final `flush()`, and remove the
     unconditional final `assert!(encoder.applied().bitrate >= nz(1_000_000))`
     at `:287` when an MFT refuses `1_000_000` with `Error::Unsupported` (as
     Intel H.264 does when `IsModifiable` is false, documented in
     `kodecs-mediafoundation/src/mf/encode.rs:146-153`). Keep strict per-step
     assertions so `Ok(())` proves `applied.bitrate == nz(rate)` and
     `Err(Error::Unsupported(_))` proves `applied() == before` + clean `hold()`
     + `flush()` (NVIDIA accepts `500k -> 1M` and rejects `1M -> 2M` on its
     fixed rate buffer).
5. **Verify on multi-GPU Windows and Linux**:
   - Run `cargo test -p kodecs-mediafoundation -- --ignored` on a multi-GPU
     (Intel + NVIDIA) Windows host and confirm every hardware encoder test
     exercises every non-software GPU and passes cleanly.
   - Run portable tests and `nix develop --command just ci` on Linux.

## Hosts

- windows - run `cargo test -p kodecs-mediafoundation -- --ignored` on a multi-GPU (Intel + NVIDIA) Windows host.
- linux - verify portable tests and `nix develop --command just ci`.

## Closes

- [#952](https://github.com/moq-dev/kodecs/issues/952)

## Related

- [#936](https://github.com/moq-dev/kodecs/issues/936) - low-bitrate Intel H.265 hardware quirk in `kodecs-mediafoundation`
- [#947](https://github.com/moq-dev/kodecs/pull/947) - multi-GPU `noisy` test precedent in `kodecs-mediafoundation`
