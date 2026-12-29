# [M] Eliminate 42–210 KiB audio stack copies (Slot/in-place init) and harden Opus/protocol rollbacks (do ... finally)

## Goal

Harden the missing early-return state restoration in
`kodecs-opus/src/opus/encoder.rt` (plus rollback paths in `kodecs-rtmp` and
`kodecs-mp4`) using Rattle's `do { ... } finally { ... }`, and eliminate the
42–210 KiB by-value stack copies and resets across `kodecs-aac`, `kodecs-aec`,
and `kodecs-opus` using in-place `&mut` / `core::slot::{Slot, with_slots}` /
`slice::get_disjoint_mut` initialization so audio encoders and decoders run
comfortably inside small WASM and worker stacks.

Non-goals: static `tools/stack-depth` CI enforcement (tracked upstream in
[kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662)); breaking
public Rust APIs of `kodecs-opus`, `kodecs-aac`, or `kodecs-aec` (owned by
[anti-misuse-apis](/quest/m2/anti-misuse-apis/README.md)); or altering audio
DSP output bits (Opus must stay 100% bit-exact with libopus 1.6.1).

## Plan

1. **Harden Opus early-return state restoration and protocol rollback paths with `do ... finally`**:
   - **`kodecs-opus/src/opus/encoder.rt:742-784`** (`encode_frames`): currently
     saves `to_mono`, mutates `self.silk_mode.to_mono = false` and
     `self.state.nonfinal_frame = !last`, and returns `Err` at internal guard
     returns (lines 776 and 779) without restoring `to_mono` or clearing
     `nonfinal_frame` (defensive hardening — no known public `Encoder::encode`
     input reaches those internal guards today). Wrap the body in
     `do { ... } finally { ... }` and state the restoration in an `ensures`
     postcondition so restoration holds statically on every exit path.
   - Audit and simplify manual save/restore or poison-on-error paths with
     `do ... finally` where it removes real duplication/bug risk:
     `kodecs-opus/src/celt/bands.rt:1178-1208` (`stereo_both_ways`
     `theta_round`), `kodecs-rtmp/src/chunk.rt:143-151` (`Decoder::next`
     poison-on-err), `kodecs-rtmp/src/capabilities.rt:96-114` (`text`
     `out.truncate(before)` on two early exits), and
     `kodecs-mp4/src/stream.rt:568-601` (`Stream::step` fail-closed poison if
     not already handled by `anti-misuse-apis/kodecs-mp4.md`).
2. **Eliminate massive stack copies in `kodecs-aac`, `kodecs-aec`, and `kodecs-opus`**:
   - **`kodecs-aac`**:
     - `src/encode.rt:210-238` (`State::new()` returns **~210 KiB** by value,
       boxed in `src/encoder.rs:102`, and overwritten by value in
       `Encoder::reset` at `src/encoder.rs:148`: `*self.state = State::new();`).
       Add in-place `init(&mut State)` / `reset(&mut State)` (or `Slot`-based
       in-place construction) so `Encoder::new` and `Encoder::reset` never
       materialize a 210 KiB stack frame.
     - `src/encode.rt:325`: `let mut other = state.tracks[second];` copies a
       **~13.8 KiB `Track`** on the stack solely to work around aliasing two
       mutable elements of `state.tracks`; replace with
       `slice::get_disjoint_mut` or `split_at_mut`.
     - Convert the 18–22 KiB decoder state structs (`QmfScratch`, `Matrix`,
       `Scratch`, `Stereo`, `High`) to in-place `reset`/`init` where boxed in
       `src/decoder.rs`.
   - **`kodecs-aec`**:
     - `src/adapt.rt:176`: `Path::shift` executes `let old = *self;`, copying
       **~42 KiB** on the stack on every delay shift! Rewrite `Path::shift`
       in place (using `copy_within` / reverse-or-forward loop over partitions)
       with zero full-struct copy.
     - Replace by-value stack construction of `Render` (~98 KiB,
       `src/render.rt:12-35`), `Aligner` (~88 KiB, `src/align.rt:51-82`), and
       `Path` (~42 KiB) with in-place `init` / `reset` (or heap-allocated
       `Box`/zeroed buffers initialized in place via `&mut` / `Slot`).
   - **`kodecs-opus`**:
     - Convert `opus_encoder` (`src/opus/encoder.rt:185`, `OpusEncoder`
       ~40+ KiB), `opus_stream` (`src/opus/stream.rt:42-88`, `OpusStream`
       ~40 KiB — also inspect whether `Copy` can be dropped once slices aren't
       needed for init), and `Tonality::reset` (`src/opus/analysis.rt:297`:
       `*self = tonality(self.rate);`) to in-place initialization/reset so
       encoder/decoder creation and reset do not copy tens of KiB on the stack.
   - **Keep `#[forbid(unsafe_code)]` intact in all Rust shells**: do NOT use
     Rust `Box::new_zeroed().assume_init()` (which requires `unsafe`).
     Instead, allocate and initialize boxed state in place inside Rattle
     (using Rattle `Box` / `Vec::try_zeroed` / `Slot` + in-place `&mut`
     `init`/`reset`, which requires zero `unsafe` in `.rt`), or expose opaque
     Rattle-allocated handles across `mir2rs` so peak stack stays small
     without weakening any Rust shell's `#[forbid(unsafe_code)]`.
3. **Verification**:
   - Prove all edited crates on Linux (`just rattle-prove`), commit updated
     `mir/` records, and verify `nix develop --command just ci`,
     `just rattle-package`, `kodecs-opus-harness` (12/12 RFC 8251 + `moq-audio`
     bit-exact), `kodecs-aac-harness`, `kodecs-aec-harness`, and tightened
     stack-size tests in `kodecs-opus/tests/alloc.rs` and
     `kodecs-aac/tests/alloc.rs` (plus add a small-stack test for `kodecs-aec`).
   - Record before/after stack high-water marks (debug & release) in PR
     `## Validation`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, harnesses, and `just rattle-package`.

## Related

- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - zero-alloc `Allows.antt` for these same audio cores
- [kodecs-aac anti-misuse API](/quest/m2/anti-misuse-apis/kodecs-aac.md) - coordinate edits to `kodecs-aac/src/{decoder,encoder}.rs`
- [kodecs-aec anti-misuse API](/quest/m2/anti-misuse-apis/kodecs-aec.md) - coordinate edits to `kodecs-aec/src/dsp.rs`
- [kodecs-opus anti-misuse API](/quest/m2/anti-misuse-apis/kodecs-opus.md) - coordinate edits to `kodecs-opus/src/safe/`
- [kixel-ai/snek#662](https://github.com/kixel-ai/snek/issues/662) - upstream `tools/stack-depth` static CI verification
