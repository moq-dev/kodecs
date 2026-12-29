# [S] Name kodecs-yuv image fields and make scaler and repack format pairs compile-time checked

## Goal

Replace `kodecs-yuv`'s unnamed tuple structs and runtime-checked format/parity
combinations with named structs and format-matched APIs before `moq-dev/moq`
adopts it, making swapped width/height, swapped Cb/Cr planes, odd-dimension YUV
scalers, cross-format scaling (`I420 -> Nv12`, `Yuyv`), and `repack -> Yuyv`
unrepresentable at compile time.

Non-goals: adding new pixel formats (e.g. 10-bit P010 or 4:4:4) or changing
the proven Rattle SIMD conversion/resampling kernels.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Replace unnamed tuple structs with named structs aligned with
  `kodecs-h264` and `kodecs-nvenc`**:
  - `Size { pub width: usize, pub height: usize }` (plus a validated
    `EvenSize` or `SubsampledSize` for 4:2:0 paths where both sides must be
    nonzero and even)
  - `Plane<B> { pub data: B, pub stride: usize }`
  - Named pixel-format structs `I420<B> { pub y: Plane<B>, pub cb: Plane<B>, pub cr: Plane<B> }`,
    `Nv12<B> { pub y: Plane<B>, pub uv: Plane<B> }`, `Yuyv<B>(pub Plane<B>)`
    (or `Yuyv<B> { pub plane: Plane<B> }`), and `Color { pub matrix: Matrix, pub range: Range }`
  (rejected: keeping positional tuple structs `Size(usize, usize)`,
  `Plane(B, usize)`, `Yuv::I420(a, b, c)` where U/V or width/height transpose
  silently).
- ✅ **Split `YuvScaler` (4:2:0, requires even dimensions at construction) from
  `PackedScaler` (any nonzero dimensions up to `2^24`), with format-matched
  methods `YuvScaler::scale_i420` and `YuvScaler::scale_nv12`** (removing
  `Scaler::half: Option<Resample>` and making `Error::Format` and odd-dimension
  `Error::Dimensions` unreachable on `scale_*`) (rejected: keeping one `Scaler`
  whose `new` accepts odd sizes and then fails later in `scale`, and whose
  `scale(Yuv, Yuv)` rejects `Yuyv` and mismatched variants at runtime).
- ✅ **Constrain `repack` destinations to 4:2:0 (`Yuv420`) or explicit typed
  conversions (`i420_to_nv12`, `nv12_to_i420`, `yuyv_to_i420`, `yuyv_to_nv12`)**
  so `repack(..., dst = Yuyv)` and identity `I420 -> I420` / `Nv12 -> Nv12`
  no-op errors become compile-time impossible, letting `Error::Format` be
  deleted completely (rejected: keeping `repack(Yuv, Yuv) -> Result<(), Error::Format>`).

### Implementation steps

1. **Named image types and compile-time format pairs (`rattle/kodecs_yuv/src/{image,resize,lib}.rs`)**:
   - Replace tuple `Size`, `Plane`, `Color`, and `Yuv::I420/Nv12/Yuyv` payloads
     with named-field structs (`Size { width, height }`, `Plane { data, stride }`,
     `I420 { y, cb, cr }`, `Nv12 { y, uv }`, `Yuyv { plane }`,
     `Color { matrix, range }`), keeping `Yuv<B>` enum wrapping `I420(I420<B>)`,
     `Nv12(Nv12<B>)`, `Yuyv(Yuyv<B>)` for `from_rgb` / `to_rgb`.
   - Replace `repack(size, Yuv, Yuv)` with explicit typed functions
     (`i420_to_nv12`, `nv12_to_i420`, `yuyv_to_i420`, `yuyv_to_nv12`), deleting
     `Error::Format`.
   - Split `Scaler` into `YuvScaler` (validating even nonzero dimensions in
     `YuvScaler::new` so `half: Resample` is always present, with
     `scale_i420(&mut self, src: I420<&[u8]>, dst: I420<&mut [u8]>)` and
     `scale_nv12(&mut self, src: Nv12<&[u8]>, dst: Nv12<&mut [u8]>)`) and
     `PackedScaler` (accepting any `1..=1<<24` dimensions with `scale(&mut self, src: Plane<&[u8]>, dst: Plane<&mut [u8]>, layout: Packed)`).
   - Keep `rattle/kodecs_yuv`'s `.rt` SIMD kernels untouched (no proof churn).

2. **Tests, compile-fail guards, docs, and verification**:
   - Add `compile_fail` doctests proving `YuvScaler` rejects cross-format
     `(I420, Nv12)` calls and `Yuyv`.
   - Update `rattle/kodecs_yuv/src/test.rs`, `kodecs-yuv/fuzz/`,
     `rattle/kodecs_yuv/README.md`, and root `llms.txt`.
   - Land with a `feat(kodecs-yuv)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown` check, `f64` reference tests,
     and doctests).

## Hosts

- linux - `just ci` and `rattle-package` run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
