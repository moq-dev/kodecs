# [S] Port kodecs-yuv image validation, row loops, and two-pass scaler driver into Rattle

## Goal

Move the remaining ~600 LOC of production Rust logic in `kodecs-yuv`
(`image.rs` 366 LOC plane bounds/stride validation and `from_rgb`/`to_rgb` row
loops, and `resize.rs` 245 LOC `YuvScaler`/`PackedScaler` allocation and
two-pass resize driver) into `kodecs-yuv`'s proven native Rattle core
(`#![total]`, `#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`),
and add `kodecs-yuv/src/lib.rt` so downstream Rattle crates (including
[site-wasm-to-snek-js](/quest/m3/retire-rust-shells/site-wasm-to-snek-js.md))
can call whole-image conversion and scaling directly without Rust wrapper
shells.

Non-goals: changing YUV filter algorithms (owned by
[yuv-aspect-aware-pass-order](/quest/m2/yuv-aspect-aware-pass-order.md) and
[yuv-mitchell-and-lanczos3-filters](/quest/m2/yuv-mitchell-and-lanczos3-filters.md));
retiring the final `Display`/`Error`/generic-`Plane<B>` `mir2rs` adapter
(owned by
[retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md));
or regressing `wasm32 +simd128` size or conversion/scaling throughput.

## Plan

1. **Port `image.rs` and `resize.rs` drivers into `kodecs-yuv/src/*.rt` and add `src/lib.rt`**:
   - Move `Size`, `Plane`, `I420`/`Nv12`/`Yuyv`/`Packed` stride/plane-length
     validation, `to_rgb`/`from_rgb`/repack row loops (`image.rs`), and
     `YuvScaler`/`PackedScaler` buffer allocation and two-pass horizontal/
     vertical resize orchestration (`resize.rs`) into `.rt`, eliminating
     per-row Rust↔Rattle FFI hops.
   - Add a thin `kodecs-yuv/src/lib.rt` library entry (matching
     `kodecs-h265/src/lib.rt`) and verify `Role::Library` proof compilation so
     `site/wasm` can import `kodecs_yuv` directly.
   - Preserve fallible OOM atomicity in `kodecs-yuv/specs/Allows.antt`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-yuv/mir/`
     records.
   - Verify native and `wasm32` (`+simd128` and scalar) `f64` reference parity,
     record before/after `just bench origin/main` and WASM size probes, and run
     `nix develop --command just ci`, `just miri kodecs-yuv`,
     `just semver kodecs-yuv`, and `just rattle-package kodecs-yuv`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just miri kodecs-yuv`, `just semver kodecs-yuv`, and `just rattle-package kodecs-yuv`.

## Related

- [yuv-aspect-aware-pass-order](/quest/m2/yuv-aspect-aware-pass-order.md) - pass-order optimization in `kodecs-yuv`
- [yuv-mitchell-and-lanczos3-filters](/quest/m2/yuv-mitchell-and-lanczos3-filters.md) - Mitchell/Lanczos3 filters in `kodecs-yuv/src/scale.rt`
- [site-wasm-to-snek-js](/quest/m3/retire-rust-shells/site-wasm-to-snek-js.md) - consumes `kodecs_yuv` via `src/lib.rt`
- [retire-pure-crate-rust-shells](/quest/m3/retire-rust-shells/retire-pure-crate-rust-shells.md) - retires the remaining thin `kodecs-yuv` adapter
