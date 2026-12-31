# [S] Fix kodecs-mediafoundation D3D11/Lock bounds, framing, and MFT edge cases

## Goal

Fix memory-safety, D3D11 validation, bitstream framing, and MFT robustness bugs
in `kodecs-mediafoundation` ahead of first publish: add `checked_mul` +
`<= isize::MAX` bounds in `Texture::to_nv12` and `Lock::new`, validate
`subresource_index` and support padded/multi-buffer software MFT outputs in
`Texture::copy_from`, replace hand-rolled `is_keyframe` with
`kodecs-h264`/`kodecs-h265`, fix `aperture()` blob-length/error handling, make
`Com` explicitly `!Send`, bound `Encoder::wait` and renegotiate
`Step::StreamChange`, and add a fuzz target for `policy.rs`.

Non-goals: removing `kodecs-mediafoundation` from `[tests.rattle-package]`
exclusions (owned by
[ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md));
adding GPU MFT hardware tests to hosted Windows Nightly (`#952`).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix all verified `kodecs-mediafoundation` bounds, D3D11, framing, and MFT
  bugs in `m1` before first publish (rejected: keeping hand-rolled Annex B
  `is_keyframe` when `kodecs-h265` is already a dependency).

1. **Fix 32-bit overflow / `isize::MAX` bounds (`mf/d3d11.rs:116-127`, `mf.rs:94-112`)**:
   - In `Texture::to_nv12`, check `(height * 3 / 2).checked_mul(pitch)` fits
     within `isize::MAX as usize` before `mapped.pData.cast::<u8>().add(row *
     pitch)`.
   - In `Lock::new`, check `lock.max <= isize::MAX as usize` before
     `std::slice::from_raw_parts(_mut)`.
   - Add `_not_send: PhantomData<*mut ()>` to `Com` (`mf.rs:53-76`) so its
     thread-affinity invariant is local rather than relying on sibling `!Send`
     fields.
2. **Fix `Texture::copy_from` (`mf/d3d11.rs:141-175`)**:
   - In the GPU path, validate `index < allocated.ArraySize`,
     `allocated.MipLevels == 1`, and `allocated.SampleDesc.Count == 1` before
     `CopySubresourceRegion`.
   - In the software fallback, use `IMF2DBuffer::ContiguousCopyTo` /
     `MF_MT_DEFAULT_STRIDE` or `ConvertToContiguousBuffer` so padded or
     multi-buffer software MFT outputs do not fail `crop.pack`.
3. **Replace hand-rolled `is_keyframe` (`policy.rs:11-44`)**:
   - Use `kodecs-h264`/`kodecs-h265` NAL parsers instead of hand-rolled
     `[0,0,0,1]`/`[0,0,1]` stripping and 1-byte H.265 inspection, fixing valid
     Annex B streams with `leading_zero_8bits` (`00 00 00 00 01 ...`) and
     rejecting truncated 1-byte or non-base-layer H.265 NALs.
4. **Fix `aperture()`, `Encoder::wait`, and `Step::StreamChange` (`mf/decode.rs:241-253`, `mf/encode.rs:311-369`)**:
   - In `aperture()`, pass `Some(&mut size)` to `GetBlob`, verify `size ==
     size_of::<MFVideoArea>()`, and propagate errors other than
     `MF_E_ATTRIBUTENOTFOUND` instead of silently disabling cropping.
   - Add a stall timeout or bounded wait to `Encoder::wait` (matching
     `kodecs-mediacodec`'s stall guard), prune stale dropped timestamps cleanly,
     and renegotiate via `GetOutputAvailableType` on `Step::StreamChange`.
5. **Add fuzz target and verify**:
   - Add a `kodecs-mediafoundation` fuzz target covering `policy.rs`
     (`is_keyframe`, `refuse_fields`, `crop`, `Crop::pack`, `retune`/`apply`,
     `Timestamps`), wired into `.github/fuzz-targets.sh`, plus unit tests for
     leading-zero Annex B and 1-byte H.265 NALs.
   - Run `nix develop --command just ci` on Linux (including the
     `x86_64-pc-windows-gnu` cross-check) and Windows hardware tests if a
     Windows GPU host is available.

## Hosts

- linux - run `just ci` (including `x86_64-pc-windows-gnu` cross-check).
- windows - run `just test kodecs-mediafoundation` (and hardware tests if a GPU MFT host is available).

## Related

- [ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md) - enables `[tests.rattle-package]` for `kodecs-mediafoundation`
- [kodecs#952](https://github.com/moq-dev/kodecs/issues/952) - Windows hardware MFT test coverage
