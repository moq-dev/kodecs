# [M] Replace AAC and AEC static initializer blobs with in-place heap initialization

## Goal

Eliminate the ~324 KiB of non-zero static `.rodata`/WASM data segments and
1-element `Vec<T>` workarounds introduced by PR `#822` in `kodecs-aac` and
`kodecs-aec`, restoring kilobyte-scale native and `wasm32 +simd128` binary
footprints (`VISION.md`) while keeping `#822`'s 256 KiB worker-stack ceiling,
`do ... finally` rollbacks, and in-place `copy_within`/`split_at_mut`/`reset()`
improvements intact.

Non-goals: reverting `#822`'s `do ... finally` hardening in `kodecs-opus` or
`kodecs-rtmp`, reverting its `copy_within`/`fill`/`split_at_mut` fixes, or
altering public Rust APIs or encoded/decoded audio output.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` audit of `#822`):

- ✅ Replace `#822`'s 9 `static INITIAL_*` globals and 1-element `Vec<T>` hacks
  in `kodecs-aac` and `kodecs-aec` with genuine in-place heap initialization
  verified against native and `wasm32 +simd128` size budgets (rejected:
  reverting `#822` wholesale; leaving ~324 KiB of static `.rodata` in place
  until `kixel-ai/rattle#94` adds `Slots<T, A>`).

1. **Measure baseline regression first**:
   - `scripts/bench-size.sh` only probes H.264 and Opus (not AAC or AEC). Measure
     stripped `wasm32 +simd128` sizes using the existing harness scripts
     (`kodecs-aac-harness/bench.sh` for AAC decode stages,
     `kodecs-aec-harness/wasm-bench.sh` for AEC), plus lightweight throwaway
     stripped release probes (native and `wasm32 +simd128`) for `kodecs-aac`
     encode+decode and `kodecs-aec` `AudioProcessor`, comparing `HEAD` against
     `4a4b7a10^` (pre-`#822`) so the regression and recovery are recorded in
     PR `## Validation`.
2. **Delete the 9 `static INITIAL_*` globals and `initial_*` exports**:
   - **`kodecs-aac`**: remove `INITIAL_STATES` (`src/encode.rt:234`, ~195 KiB
     with non-zero `Voice.limits = [f32::INFINITY; 64]`, `Track.scale =
     [-1; CELLS]`, `Grid.sizes = [1; 8]`), `INITIAL_SCRATCH`
     (`src/filterbank.rt:52`), `INITIAL_MATRIX` (`src/hf.rt:44`),
     `INITIAL_HIGH` (`src/hf.rt:75`), `INITIAL_STEREO` (`src/hybrid.rt:40`),
     `INITIAL_QMF_SCRATCH` (`src/qmf.rt:19`), and their `initial_*` entries in
     `kodecs-aac/snek.toml`.
   - **`kodecs-aec`**: remove `INITIAL_PATH` (`src/adapt.rt:35`, ~41 KiB with
     non-zero `doubt = [[1.0; 88]; 24]`), `INITIAL_ALIGNER` (`src/align.rt:78`,
     ~88 KiB with non-zero `least = AHEAD, most = -PAUSE`), `INITIAL_RENDER`
     (`src/render.rt:28`, ~100 KiB), and their `initial_*` entries in
     `kodecs-aec/snek.toml`.
3. **Initialize directly into heap storage without large stack frames or static templates**:
   - Replace the 1-element `Vec<T>` fields (`scratch`, `bands`, `saved`,
     `work`, `right`, `state`, `aligner`) in `kodecs-aac/src/{decoder,encoder}.rs`
     and `kodecs-aec/src/dsp.rs` with single-object heap ownership (`Box<T>`
     or opaque `.rt` handles where appropriate), keeping `Vec<T>` only for
     genuinely channel-count-sized collections (`renders`, `paths`,
     `saved_high`, `work_high`).
   - Implement in-place initialization that neither builds a 40–200 KiB struct
     on the stack nor embeds a static template in `.rodata`/WASM data:
     - For `kodecs-aac/src/encode.rt:255`, rewrite `State::reset(&mut self)` to
       reset each `Voice` field directly instead of copying from
       `INITIAL_STATES[0].voices`.
     - For all-zero or mostly-zero structs, zero-allocate on the heap (e.g.
       zeroed heap allocation or `.rt` `init(&mut self)` over zeroed storage,
       or Rattle `Slot`/`Box::try_new_zeroed` where pinned `snek-v0.2.0`
       supports it) and run a small `&mut self` `init(&mut self)` in `.rt` to
       fill only the non-zero fields (`Voice.limits`, `Track.scale`,
       `Grid.sizes`, `Path.doubt`, `Aligner.{least, most}`).
     - Preserve `specs/Allows.antt` (`no_more`) compatibility for both crates
       (coordinating with open PR `#821`): keep steady-state `.rt` processing
       and `&mut self` `init`/`reset` functions 100% allocation-free (`no_more`)
       by keeping heap allocation in the thin Rust shell (or scoped cleanly if
       any `.rt` constructor allocates).
     - If pinned `snek-v0.2.0` / `mir2rs` prevents zero-copy heap placement of
       large value structs without `unsafe`, file a concrete issue on
       `kixel-ai/snek` or `kixel-ai/rattle` (referencing `kixel-ai/rattle#94`)
       and keep the thin Rust shell `#[forbid(unsafe_code)]`.
4. **Verification**:
   - Prove both crates on Linux (`just rattle-prove`), commit refreshed `mir/`
     records, and run `nix develop --command just ci`, `just rattle-package`,
     `kodecs-aac-harness/parity.sh`, `kodecs-aec-harness/parity.sh`, and both
     256 KiB worker-stack tests (`kodecs-aac/tests/alloc.rs`,
     `kodecs-aec/tests/alloc.rs`) in debug and release.
   - Verify native and `wasm32 +simd128` probe sizes (via
     `kodecs-aac-harness/bench.sh`, `kodecs-aec-harness/wasm-bench.sh`, and
     the throwaway native/WASM probes) return to pre-`#822` kilobyte baselines
     (~127 KiB AAC encode probe, ~152 KiB AEC WASM probe) with stack high-water
     marks still comfortably under 256 KiB.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, parity scripts, and size checks.

## Related

- [opus-avx2-and-alloc-cleanup](/quest/m1/opus-avx2-and-alloc-cleanup.md) - sibling `#822`/`#823` cleanup for `kodecs-opus`
- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - preserve `no_more` certification on `kodecs-aac` and `kodecs-aec`
- [kixel-ai/rattle#94](https://github.com/kixel-ai/rattle/issues/94) - upstream `Slots<T, A>` placement support
