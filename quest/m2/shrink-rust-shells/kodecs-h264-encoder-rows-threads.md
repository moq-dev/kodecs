# [M] Port kodecs-h264 multi-threaded wavefront row scheduler (encode/rows.rs) into Rattle

## Goal

Move `kodecs-h264/src/encode/rows.rs` (197 LOC) and the multi-threaded frame
dispatch in `kodecs-h264/src/encode/mod.rs` into `kodecs-h264`'s native Rattle
core once `mir2rs` lowers Rattle `std::thread` / scoped worker pools
([kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933)), retiring
the last non-trivial Rust code in `kodecs-h264` while preserving deterministic
1/2/4/8-thread bit-identical output and `wasm32` single-threaded compilation.

Non-goals: degrading single-threaded or 8-thread encode throughput; breaking
bit-identical output across thread counts; or leaving `encode/rows.rs` as a
permanent Rust stand-in.

## Plan

1. **Port wavefront row synchronization into `kodecs-h264/src/encode_rows.rt`**:
   - Port `Row`, `Around`, `most(width, height)`, and the two-macroblock-lag
     row-parallel wavefront scheduler (`encode/rows.rs`) into Rattle using
     Rattle's proved synchronization primitives (`Mutex`, `Condvar`, atomics,
     `std::thread`) with deterministic output ordering independent of thread
     count — preserving the persistent worker pool, reused row-wavefront
     storage, and decoupled deblocking/CABAC from
     [h264-encode-multicore-scaling](/quest/m2/physics-limits/h264-encode-multicore-scaling.md)
     rather than re-introducing per-frame thread spawns, per-frame cell
     allocations, or a global serial deblock mutex.
   - Ensure `wasm32` builds compile cleanly on the single-threaded path without
     invoking thread spawn.
2. **Delete `kodecs-h264/src/encode/rows.rs` and fold final `encode/mod.rs` dispatch into `.rt`**:
   - Remove the Rust thread-pool shell so `Encoder::encode` executes end-to-end
     inside `kodecs-h264`'s native Rattle core for both 1-thread and N-thread
     configs.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Verify bit-identical Annex B output across 1, 2, 4, and 8 threads and
     record before/after `just bench origin/main` multi-threaded encode speed
     in PR `## Validation`.
   - Run `nix develop --command just ci` (including `wasm32` and ThreadSanitizer
     if supported), `just reference`, `just semver kodecs-h264`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, multi-threaded `just bench`, `just reference`, `just ci`, and `just rattle-package kodecs-h264`.

## Required

- [kodecs-h264-encoder-macroblock-me](/quest/m2/shrink-rust-shells/kodecs-h264-encoder-macroblock-me.md) - puts macroblock encoding inside `.rt` before moving row-parallel dispatch into `.rt`
- [h264-encode-multicore-scaling](/quest/m2/physics-limits/h264-encode-multicore-scaling.md) - eliminates per-frame thread spawn, cell allocs, and global serial deblock lock so the Rattle port inherits the pooled safe architecture

## Waiting

- kixel-ai/snek: [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933) (`mir2rs` support for `std::thread` / lifting `intrinsic spawn` refusal) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 933 -R kixel-ai/snek --json state` and `snek.toml`

## Related

- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the remaining thin `kodecs-h264` Rust adapter
