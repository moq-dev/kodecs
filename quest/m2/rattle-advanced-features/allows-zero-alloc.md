# [S] Certify zero-alloc Rattle cores with specs/Allows.antt (no_more) and remove hot-path Vec churn

## Goal

Statically certify via `specs/Allows.antt` (`no_more`) that our zero-alloc
native-Rattle codec, pixel, bitstream, FLV, and H.264 kernel cores perform
zero heap allocations and zero system calls on every input, eliminating the
remaining tiny hot-path `Vec` allocation in `kodecs-flv`.

Non-goals: rewriting container/protocol crates that inherently grow dynamic
buffers (`kodecs-mp4`, `kodecs-srt`, `kodecs-rtsp`, `kodecs-rtmp`, remaining
`kodecs-srt` tracked in
[srt-fallible-alloc](/quest/m2/rattle-advanced-features/srt-fallible-alloc.md));
converting `kodecs-h264/src/dpb.rt` and `rattle/kodecs_h265/src/dpb.rt` to
fixed storage (split out to
[dpb-fixed-storage-no-more](/quest/m2/rattle-advanced-features/dpb-fixed-storage-no-more.md)
waiting on [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121));
changing public Rust crate APIs.

## Plan

All of these already work on pinned `snek-v0.2.0` (`RattleDescriptions.Mode.no_more`
in `specs/Allows.antt`, staged automatically by `just/rattle.py` and `snek/src/plan.rs`):

1. **Certify already-zero-alloc cores with `[ ("", no_more) ]` (and scope allocating Opus constructors)**:
   - Add `specs/Allows.antt` with `("", no_more)` to `kodecs-aac`, `kodecs-aec`,
     and `rattle/kodecs_yuv`.
   - For `kodecs-opus`, PR `#822` added `Box::try_new_in` to the `.rt`
     constructors (`opus_encoder`, `opus_stream`, `Streams::new`). Scope those
     constructors as `allocations` or `fallible_allocations` while certifying
     every steady-state encode/decode/conceal/reset/DSP function as `no_more`
     (open PR `#821` uses `allocations` on `opus::{encoder,stream,player}` and
     [opus-avx2-and-alloc-cleanup](/quest/m1/opus-avx2-and-alloc-cleanup.md)
     tightens them to `fallible_allocations` or all-`no_more`).
   - This turns the sampled `GlobalAlloc` runtime checks in
     `kodecs-opus/tests/alloc.rs` and `kodecs-aac/tests/alloc.rs` into
     universal static MIR proofs for the `.rt` cores (keep the runtime tests to
     cover the thin Rust shells).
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
4. **Certify H.264 proven kernels `no_more`**:
   - Add `kodecs-h264/specs/Allows.antt` with `("", allocations)` as the crate
     default and explicit `no_more` prefix entries for the proven zero-alloc
     kernels (`"engine"`, `"luma"`, `"chroma"`, `"blend"`, `"scalar"`,
     `"rows"`, `"block_fits"`, `"weights_fit"`).
   - Fixed-storage conversion and `"dpb"` `no_more` certification for
     `kodecs-h264/src/dpb.rt` (and `rattle/kodecs_h265/src/dpb.rt`) are split
     out to
     [dpb-fixed-storage-no-more](/quest/m2/rattle-advanced-features/dpb-fixed-storage-no-more.md)
     (`#836`, waiting on
     [kixel-ai/rattle#121](https://github.com/kixel-ai/rattle/issues/121)).
5. **Verification**:
   - Prove all edited crates on Linux (`just rattle-prove`), commit updated
     `mir/` records, and run `nix develop --command just ci` and
     `just rattle-package`.
   - Update affected crate `README.md` trust-boundary notes to state that
     Rattle MIR proves zero heap allocation for the `no_more`-certified `.rt`
     modules (while thin Rust shells remain tested only).

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.

## Related

- [kodecs#835](https://github.com/moq-dev/kodecs/issues/835) - companion OOM-free certification for allocating container/protocol cores
