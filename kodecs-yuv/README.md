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

Each kernel takes a whole row, or sixteen for the scaler, and works on 32
pixels at a time in lanes of 16 bits. On x86-64 it checks once per call for
AVX2 and else uses SSE2. AArch64 uses NEON. WebAssembly uses SIMD only if built
with `-C target-feature=+simd128`.

## Verification

`just rattle-prove` verifies the native Rattle program in `src/main.rt` and
its modules. The MIR proof covers termination, absence of panics, bounds
and checked scalar arithmetic. SIMD integer operations have wrapping
semantics. The proof does not say that lanes stay in range or that the output
is right, and does not cover the Rust that checks layouts and walks rows,
the generated Rust or its SIMD runtime. The tests compare all of these with
direct f64 equations, and check that WebAssembly, scalar and SIMD, writes the same bytes. In the tests no sample is off by more than one, for
reductions of up to 240 to 1 along each side, and flat areas keep their level exactly at any ratio.
At hundreds to one there are few of the 16384 units of weight for each sample, so a picture made
to match how they round can be off by a few levels. Beyond 240 to 1 so can regular stripes: by up to three in the
tests, and by less than eight for the worst found at 65536 to 1.
Run `cargo test -p kodecs-yuv -- --nocapture` for error and PSNR measurements,
and `just fuzz yuv_convert` or `just fuzz yuv_scale` in the workspace dev shell to fuzz.

Git builds use the pinned snek via the workspace development shell.
`just rattle-package` materializes Rust in the archive for offline Cargo builds.

The native-Rattle pixel modules are certified with `specs/Allows.antt` as `no_more` paths. Their MIR permits no heap allocation or system call. The thin Rust adapters remain covered by the crate tests.
