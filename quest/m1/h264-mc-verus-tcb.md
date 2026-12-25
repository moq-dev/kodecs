# [S] Verify kodecs-h264 MC guard and align Verus/unsafe docs

## Goal

Close the unverified `mc::within`/`mc::check` trusted computing base gap inside
`kodecs-h264/src/decode/mc.rs` and update `kodecs-h264/README.md` and
`kodecs-h264/src/decode/mod.rs` so they accurately state the Verus-proven vs
test-verified `unsafe` boundary.

Non-goals: expanding Verus to new files outside its existing `AGENTS.md`
surface, or adding raw-pointer Verus contracts for `Kernels::chroma` or
`mc::simd::weighted`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` code/docs/TCB audit):

- ✅ Verify `mc::within`/`mc::check` inside `kodecs-h264/src/decode/mc.rs` for
  luma `filter`/`blend` and tighten the Verus/`unsafe` docs to list the
  test-verified SIMD wrappers (`Kernels::chroma`, `mc::simd::weighted`,
  `deblock`, `transform`) (rejected: leaving `mc::within` unverified; also
  adding a Verus memory contract for `Kernels::chroma`).

Work:

1. **Close the unverified `mc::check` / `mc::within` gap (`kodecs-h264/src/decode/mc.rs:670-710`)**:
   - No Verus-verified function currently calls `mc::interpolate` (only unverified
     `decode/slice/inter.rs:696` and `encode/macroblock/inter.rs` do), so
     runtime safety of `unsafe { filter }` (`mc.rs:199`) and `unsafe { blend }`
     (`mc.rs:809`) depends on `mc::check` (`#[verifier::external_body]`) calling
     unverified `mc::within`, which Verus never proves implies `contract(...)`
     (`mc.rs:120-127`).
   - Verify `mc::within` and remove `#[verifier::external_body]` from
     `mc::check` (or restructure into a Verus-verified runtime guard whose
     `ensures` directly establishes `contract(...)` and `blend`'s precondition
     without `usize`/`u64` overflow on 32- and 64-bit targets).
2. **Align Verus and `unsafe` documentation (`kodecs-h264/README.md:66-68`, `kodecs-h264/src/decode/mod.rs:3-5`)**:
   - Narrow `kodecs-h264/README.md` from *"every motion compensation kernel call
     meets its memory contract"* to luma `filter`/`blend` calls through
     `mc::interpolate`.
   - Replace *"The rest is safe Rust"* in `kodecs-h264/src/decode/mod.rs` with
     an explicit summary of the test-verified `unsafe` SIMD wrappers outside
     Verus (`Kernels::chroma`, `mc::simd::weighted`, `deblock.rs`,
     `deblock/strength.rs`, `transform.rs`, `transform/simd.rs`).
3. **Verify**: run `nix develop --command just ci` (including `just verify` on
   Linux).

## Hosts

- linux - Verus proofs (`just verify`) run on Linux

## Related

- [Port kodecs-h264 CABAC and motion compensation to native Rattle](/quest/m2/kodecs-h264-cabac-mc-rattle.md) - will later retire `mc.rs` Verus proofs once native Rattle MC graduates; this quest closes the active TCB and doc gap in the meantime
