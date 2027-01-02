# kodecs-yuv

8-bit YUV conversion and resizing with no dependencies. Supply borrowed
planes with byte strides, including any padding. A final row may end after
its last visible byte. Width must be positive and even. Height must be positive
and even for I420 and NV12. YUYV also accepts an odd height.

```rust
use kodecs_yuv::{Color, Matrix, Nv12, Packed, Plane, Range, Size, Yuv, to_rgb};
let src = Yuv::Nv12(Nv12 { y: Plane { data: &[16; 4][..], stride: 2 }, uv: Plane { data: &[128, 128][..], stride: 2 } });
let mut rgba = [0; 16];
to_rgb(Size { width: 2, height: 2 }, src, Plane { data: &mut rgba, stride: 8 }, Packed::Rgba,
       Color { matrix: Matrix::Bt709, range: Range::Limited })?;
assert_eq!(rgba, [0, 0, 0, 255].repeat(4).as_slice());
# Ok::<_, kodecs_yuv::Error>(())
```

`from_rgb` and `to_rgb` apply the ITU-R BT.601, BT.709 or BT.2020
non-constant-luminance matrix to gamma-encoded samples. No transfer function
or primaries conversion is applied. Chroma is box averaged before rounding
and shared across each block on reconstruction. Alpha is ignored and
written opaque. Typed conversion functions convert between I420 and NV12 without rounding and vertically average YUYV chroma when targeting a 4:2:0 format. These conversions require an even height.

`YuvScaler` resizes I420 and NV12 between two fixed even sizes. `PackedScaler` resizes packed pixels between any two fixed sizes. They
compute their weights once and keep scratch, so later frames of the same kind allocate nothing. No side may be longer than 65536, which bounds what they allocate, and
running out of memory is an error. Both filters are centred on output pixels and widen
with the reduction, so fine patterns turn into their mean and do not alias.
Bilinear is a triangle and Catmull-Rom a sharper cubic that costs up to twice as
much. Each filter is cut off at the borders and made to add up to one. Every
channel is filtered by itself: premultiply colours that have partly
transparent alpha, and undo it afterwards.

```rust
use kodecs_yuv::{Filter, Packed, PackedScaler, Plane, Size};
let mut scaler = PackedScaler::new(Size { width: 3, height: 1 }, Size { width: 1, height: 1 }, Filter::Bilinear)?;
let mut grey = [0; 3];
scaler.scale(Plane { data: &[0, 0, 0, 255, 255, 255, 0, 0, 0], stride: 9 }, Plane { data: &mut grey, stride: 3 }, Packed::Rgb)?;
assert_eq!(grey, [109; 3]);
# Ok::<_, kodecs_yuv::Error>(())
```

## Speed

Conversion kernels process rows in blocks of 32 pixels. The scaler compares the cost of filtering rows or columns first, including
the number of taps and the width of the SIMD kernels. Short filters usually
run sixteen rows at a time. For large reductions and extreme aspect changes,
the scaler can instead use scalar dot products with higher precision weights
and a single row or column of intermediate sums. The vector kernels check
once per image for AVX2 on x86-64 and otherwise use SSE2. AArch64 uses NEON. WebAssembly uses SIMD only if built
with `-C target-feature=+simd128`.

## Verification

Rattle callers can import `kodecs_yuv::image` for whole-image conversions
and `kodecs_yuv::resize` for both scalers from `src/lib.rt`. The program in
`src/main.rt` exercises the same modules for Rust translation.
`just rattle-prove` checks termination, absence of panics, bounds
and checked scalar arithmetic in MIR, including the stride and plane
checks, row loops, and both pass orders. SIMD integer operations have wrapping
semantics. The proof does not say that lanes stay in range or that the output
is right, and does not cover the Rust adapters, generated Rust or SIMD runtime. The tests compare all of these with
direct f64 equations, and check that WebAssembly, scalar and SIMD, writes the
same bytes. The tests check that flat areas remain exact and that no sample differs by
more than one level, including reductions of 65536 to 1 in either direction.
Run `cargo test -p kodecs-yuv -- --nocapture` for error and PSNR measurements,
and `just fuzz yuv_convert` or `just fuzz yuv_scale` in the workspace dev shell to fuzz.

Git builds use the pinned snek via the workspace development shell.
`just rattle-package` materializes Rust in the archive for offline Cargo builds.

`specs/Allows.antt` keeps the default `no_more` contract. Conversion and
filtering perform no allocations. Scaler setup and packed scratch growth
use fallible allocations. Growth commits both buffers together before
writing output, so an allocation failure leaves the previous scaler usable.
