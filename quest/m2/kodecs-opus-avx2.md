# [S] Delete kodecs-opus's AVX2 path

## Goal

`kodecs-opus` compiles one set of kernels on every platform and forbids `unsafe`
code outright. Output stays bit-exact with scalar libopus.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Delete it (rejected: keeping it). On a synthetic signal it gained up to 1% on
  voice encode, 10% on stereo music encode, and nothing on decode, while encoding
  already runs at 150 to 230 times real time. It holds the crate's only `unsafe`
  call and doubles the test matrix.

Remove the dispatch in `kodecs-opus/src/kernels.rs`, the scalar and AVX2 split in
`kodecs-opus-harness`, and the AVX2 wording in the README, the
[code audit](/quest/m2/audit-code.md), and the
[invariants audit](/quest/m2/audit-invariants.md). Replace `deny(unsafe_code)` and
its exception with `forbid(unsafe_code)`. Move `opus_decode` and `opus_encode` in
`fuzz.yml` to the hosted ARM runners if AVX2 was their only reason for x86_64.

Report encode and decode times before and after on the harness's real speech and
music, whatever they show.
