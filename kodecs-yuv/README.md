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
running out of memory is an error. All four filters are centred on output pixels and widen
with the reduction to suppress aliasing. `Filter::Bilinear` uses a triangle.
`Filter::CatmullRom` is a sharper cubic, while `Filter::Mitchell` uses the
Mitchell–Netravali cubic with B = C = 1/3 for less ringing.
`Filter::Lanczos3` uses a three-lobe windowed sinc with the widest footprint.
Weights are cut off at the borders and normalized to sum to one. Unscaled axes
are copied exactly, even for Mitchell. Each channel is filtered separately.
Premultiply colours that have partly transparent alpha, and undo it afterwards.

```rust
use kodecs_yuv::{Filter, Packed, PackedScaler, Plane, Size};
let mut scaler = PackedScaler::new(Size { width: 3, height: 1 }, Size { width: 1, height: 1 }, Filter::Bilinear)?;
let mut grey = [0; 3];
scaler.scale(Plane { data: &[0, 0, 0, 255, 255, 255, 0, 0, 0], stride: 9 }, Plane { data: &mut grey, stride: 3 }, Packed::Rgb)?;
assert_eq!(grey, [109; 3]);
# Ok::<_, kodecs_yuv::Error>(())
```

## Speed

Conversion kernels process rows in blocks of 32 pixels, using direct plane copies plus SIMD UV interleave/deinterleave for 4:2:0-to-4:2:0 repacks. The scaler compares the cost of vertical-first and horizontal-first SIMD bands against scalar line passes, including the number of taps and kernel width. Short filters run sixteen rows at a time in Q14 vertical-first or horizontal-first bands (using a bounded rolling Q6 ring when both axes change). Wide reductions that exceed the Q14 error budget stay vectorized via Q14/Q18/Q22 vertical bands paired with split-weight Q26 horizontal SIMD passes—for example, 3840×2160 → 160×90, 3840×2160 → 240×136, 1920×1080 → 64×36, and 1280×720 → 16×10 stay vectorized across all four filters. Extreme aspect changes (such as 65536×1 ↔ 1×65536) use scalar Q26 dot products over a single intermediate line so scratch remains bounded.

The vector kernels check once per image or scaler call for AVX2 on x86-64 (keeping setup, weight generation, and validation single-copy) and otherwise use SSE2. AArch64 uses NEON. WebAssembly uses SIMD only if built with `-C target-feature=+simd128`.

## Verification

Rattle callers can import `kodecs_yuv::image` for whole-image conversions
and `kodecs_yuv::resize` for both scalers from `src/lib.rt`. The program in
`src/main.rt` exercises the same modules for Rust translation.
`just rattle-prove` checks termination, absence of panics, bounds
and checked scalar arithmetic in MIR, including the stride and plane
checks, row loops, and both pass orders. At setup the scaler verifies the exact
Q14 or Q26 sum and bounds the sum of absolute weights by twice that unit.
The check's postcondition bounds the resulting dot products, including the
rounding offsets for signed Q6 intermediates. SIMD integer operations have wrapping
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
