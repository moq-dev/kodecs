# [S] Certify zero-alloc Rattle cores with specs/Allows.antt (no_more) and remove hot-path Vec churn

## Goal

Statically certify via `specs/Allows.antt` (`no_more`) that our zero-alloc
native-Rattle codec, pixel, bitstream, FLV, and H.264 kernel/DPB cores perform
zero heap allocations and zero system calls on every input, eliminating the
remaining tiny hot-path `Vec` allocations in `kodecs-flv` and
`kodecs-h264/src/dpb.rt`.

Non-goals: rewriting container/protocol crates that inherently grow dynamic
buffers (`kodecs-mp4`, `kodecs-srt`, `kodecs-rtsp`, `kodecs-rtmp`, owned by
[allows-fallible-alloc](/quest/m2/rattle-advanced-features/allows-fallible-alloc.md));
changing public Rust crate APIs (owned by
[anti-misuse-apis](/quest/m2/anti-misuse-apis/README.md)); or refactoring
`kodecs-h264` syntax/transforms currently in flight in
[syntax-and-transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md).

## Plan

All of these already work on pinned `snek-v0.2.0` (`RattleDescriptions.Mode.no_more`
in `specs/Allows.antt`, staged automatically by `just/rattle.py` and `snek/src/plan.rs`):

1. **Certify already-zero-alloc cores with `[ ("", no_more) ]`**:
   - Add `specs/Allows.antt` with `("", no_more)` to `kodecs-opus`,
     `kodecs-aac`, `kodecs-aec`, and `rattle/kodecs_yuv`. This turns the
     sampled `GlobalAlloc` runtime checks in `kodecs-opus/tests/alloc.rs` and
     `kodecs-aac/tests/alloc.rs` into universal static MIR proofs for the `.rt`
     cores (keep the runtime tests to cover the thin Rust shells).
2. **Make `kodecs-flv` 100% zero-alloc**:
   - Replace the sole heap allocation in `kodecs-flv/src/media.rt:198`
     (`write_track` allocating a `Vec<u8>` for a `<= 13`-byte header prefix)
     with a fixed stack return `([u8; 13], usize)`, update the thin adapter in
     `kodecs-flv/src/shell.rs`, and add `kodecs-flv/specs/Allows.antt` with
     `("", no_more)`.
3. **Certify `rattle/rbsp` zero-alloc outside `escape`**:
   - Add `rattle/rbsp/specs/Allows.antt` with `("", no_more)` and
     `("escape", fallible_allocations)` (or `allocations` until `escape.rt`
     uses `try_reserve_exact`), certifying `start_code`, `bits`, and `annex_b`
     zero-alloc.
4. **Eliminate hot-path `Vec` churn in `kodecs-h264/src/dpb.rt` and certify H.264 kernels `no_more`**:
   - `kodecs-h264/src/dpb.rt` currently allocates `Vec::with_capacity(16/34)`
     and pushes into `Vec<u8>` outputs across internal helpers (`remark` L139,
     `pruned` L151, `shown` L164, `place` L339, `ranked` L355/L361 — called
     twice per B-slice, `moved` L389, `initial` L765) and public methods
     (`Core::frames`, `copy` L475, `clear` L508, `store` L618, `room` L676,
     `settle` L707, `flush` L720, `list` L730, `show` L789, `bump` L802)
     despite tiny fixed bounds (`MAX_FRAMES = 16`, `MAX_LIST = 32`). Replace
     all internal and output `Vec` parameters/returns in `dpb.rt` with
     fixed-capacity stack arrays (`[Frame; 16]` + len, `[u8; 17]` + len for
     emitted slot lists because one `store` can bump 16 waiting references plus
     emit the current non-reference picture, and `[u8; 32]` + len for reference
     lists) or `Slot`-backed fixed storage, translating to the unchanged public Rust
     `Dpb<H>` API in `kodecs-h264/src/dpb.rs` (and coordinating with
     [h265-dpb](/quest/m2/kodecs-vaapi-rewrite/h265-dpb.md) so
     `rattle/kodecs_h265/src/dpb.rt` follows the same zero-alloc pattern if
     already landed).
   - Add `kodecs-h264/specs/Allows.antt` with `("", allocations)` as the crate
     default (so syntax/parser work in PR #766 is not blocked) and explicit
     `no_more` prefix entries for `"engine"`, `"luma"`, `"chroma"`, `"blend"`,
     `"scalar"`, `"rows"`, and `"dpb"` (plus `"transform"` once PR #766 lands).
5. **Verification**:
   - Prove all edited crates on Linux (`just rattle-prove`), commit updated
     `mir/` records, run `nix develop --command just ci`, `just rattle-package`,
     and `kodecs-h264`'s `dpb` `klaw::history` model tests.
   - Update affected crate `README.md` trust-boundary notes to state that
     Rattle MIR proves zero heap allocation for the `no_more`-certified `.rt`
     modules (while thin Rust shells remain tested only).

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Related

- [allows-fallible-alloc](/quest/m2/rattle-advanced-features/allows-fallible-alloc.md) - companion OOM-free certification for allocating container/protocol cores
- [fast-scanning-and-h265-zero-alloc](/quest/m2/rattle-advanced-features/fast-scanning-and-h265-zero-alloc.md) - extends `no_more` to H.265 streaming slice-header parsing
- [h265-dpb](/quest/m2/kodecs-vaapi-rewrite/h265-dpb.md) - sibling DPB core that can share the fixed-array zero-alloc layout
- [syntax-and-transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - concurrent `kodecs-h264` port kept unblocked by crate-default `allocations`
