# [S] Fix kodecs-mediafoundation uninit MFCreateMemoryBuffer UB and Map/Unmap guard

## Goal

Eliminate undefined behavior in `kodecs-mediafoundation` when writing into newly
allocated `IMFMediaBuffer` memory (`MFCreateMemoryBuffer` does not guarantee
zero-initialization, so handing it out as `&mut [u8]` is UB), wrap D3D11
`Map`/`Unmap` in a RAII `Drop` guard so panics or early returns never leave a
staging texture mapped, and add `isize::MAX` byte-length checks on COM pointer
slices.

Non-goals: changing `kodecs-mediafoundation`'s public API; rewriting Intel
`policy::buffer_floor` heuristics from `#947`; unifying cross-crate hardware
APIs (owned by [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md)).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Fix the uninit `&mut [u8]` UB and `Map`/`Unmap` guard in `m1`** ahead of
  any `0.1.0` publish of `kodecs-mediafoundation`.

1. **Use `&mut [MaybeUninit<u8>]` in `Lock::write` (`kodecs-mediafoundation/src/mf.rs:120-143`)**:
   - Change `Lock::write(&mut self, len: usize)` to return
     `Result<&mut [MaybeUninit<u8>], Error>` via
     `slice::from_raw_parts_mut(self.data.cast::<MaybeUninit<u8>>(), len)`.
   - Update `memory()` (`src/mf.rs:138-145`) and all callers (writing encoded
     bytes / NV12 planes) to initialize every byte through `MaybeUninit` (e.g.,
     `copy_from_slice` over `MaybeUninit` or `MaybeUninit::write_slice`-style
     helper) before calling `buffer.SetCurrentLength(size)`.
2. **Add a RAII `Map`/`Unmap` guard in `Texture::to_nv12` (`kodecs-mediafoundation/src/mf/d3d11.rs:116-143`)**:
   - Introduce a small scoped `Mapped<'a>` guard whose `Drop` calls
     `context.Unmap(...)` unconditionally, replacing the manual post-`pack_nv12`
     `Unmap` call.
3. **Bound COM array lengths by `isize::MAX` bytes**:
   - In `Mft::list` (`src/mf.rs:249`), check
     `(count as usize).checked_mul(size_of::<...>()).is_some_and(|n| n <= isize::MAX as usize)`
     before `slice::from_raw_parts_mut`, matching `Lock::new`.
   - `modes` (`src/mf/encode.rs`) builds no slice: it moves each VARIANT out with
     `values.add(index).read()`. Check the same byte extent before that loop, and
     still free the COM allocation when it is refused.
4. **Verification**:
   - Run `just ci` on Linux (verifying `x86_64-pc-windows-gnu` cross-check and
     portable tests/fuzz replay) and run Windows live multi-GPU hardware tests
     (`just ci` on Windows) so all NVIDIA + Intel GPUs stay green.

## Hosts

- windows - compile and run `kodecs-mediafoundation` live multi-GPU hardware tests.
- linux - verify cross-check and portable tests under `just ci`.

## Related

- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - `m2` hardware crate API & fuzz-plumbing consistency
