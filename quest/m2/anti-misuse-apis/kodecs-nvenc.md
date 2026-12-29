# [S] Hide kodecs-nvenc raw sys/cuvid bindings and make config and pinned buffers valid by construction

## Goal

Make `kodecs-nvenc`'s raw bindgen (`sys`) and dynamically loaded (`cuvid`) C
bindings 100% private—completing binding encapsulation across all five Linux
hardware crates alongside `kodecs-v4l`, `kodecs-pipewire`, `kodecs-alsa`, and
[typed-api-and-shell.md](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md)—while
deleting dead trap fields from `decode::Config` and making `Framerate`, `Rate`,
`Qp`, and `cuda::Pinned` valid by construction.

Non-goals: removing `cuda::Buffer::address()` or `Arc<CudaContext>` (both are
actively used by `moq-dev/moq`'s `moq-video` for Vulkan/CUDA interop and GPU
monitoring); adding AV1 encoding or `cuvidGetDecodeStatus` concealed-picture
reporting (separate feature work); changing GPU pipeline/retirement internals.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Make `mod sys;` and `mod cuvid;` private in `kodecs-nvenc/src/lib.rs`**,
  moving `Status` (and `UnknownStatus`) to `cuda::Status` (since
  `cuda::Error::Call { status }` exposes it) and adding a typed
  `decode::load() -> Result<(), LoadError>` probe to replace `moq-video`'s sole
  `cuvid` call (`rs/moq-video/src/decode/backend/nvdec.rs:83` only checks
  `cuvid::Api::get().is_err()`, and `moq-dev/moq` has zero `kodecs_nvenc::sys`
  imports) (rejected: keeping raw `sys` and `cuvid::Api` function pointers
  public indefinitely).
- ✅ **Preserve `cuda::Buffer::address()` and `Arc<CudaContext>`** because
  `moq-dev/moq` (`rs/moq-video/src/frame/cuda.rs`, `src/gpu/nvidia.rs`) shares
  CUDA contexts and device pointers with Vulkan interop (rejected: hiding
  `CudaContext` or `address()` and breaking `moq-video`'s zero-copy GPU path).
- ✅ **Delete dead trap fields `decode::Config::{chroma, bit_depth}` and the
  unused `decode::Chroma` enum**, since `caps::check_format` unconditionally
  refuses anything except 8-bit 4:2:0 (`decode.rs:101-106`)—if 10-bit or 4:4:4
  decode is added later, introduce a supported enum variant then rather than
  exposing variants that always fail (rejected: keeping `Chroma::{Monochrome,
  Yuv422, Yuv444}` and `bit_depth: u8` as dead runtime-rejected traps).
- ✅ **Validate `Framerate`, `Rate`, `Qp`, `cuda::Pinned`, and NV12 dimensions
  at construction**:
  - Use `NonZeroU32` for `Framerate::{numerator, denominator}` and
    `Rate::{Constant, Quality}`'s `bitrate` and `buffer` (plus `Encoder::set_bitrate(NonZeroU32)`),
    and a validated `QualityLevel` / `QpValue` (`0..=51` / `1..=51`) and
    validated `Qp::new(min, max)` / `Qp::range(min..=max)` so zero framerates,
    zero bitrates/buffers, out-of-range QPs, and `min > max` QP bounds cannot be
    represented.
  - Change `cuda::Pinned::new(cuda: &Arc<CudaContext>, size: Size) -> Result<Self, Error>`
    (storing `size` and allocating `width * height * 3 / 2` internally) instead
    of taking a raw byte count `len: usize` that fails later in
    `upload_pinned`/`download_pinned` when miscomputed (rejected: keeping raw
    `usize` byte-length allocation on `Pinned`).

### Implementation steps

1. **Privatize `sys` and `cuvid` (`kodecs-nvenc/src/{lib,cuvid,cuda,decode}.rs`)**:
   - Change `pub mod sys;` and `pub mod cuvid;` to `mod sys;` and `mod cuvid;`
     (adding `#![warn(unnameable_types)]` to `src/lib.rs` to enforce zero raw
     type leakage, matching `kodecs-v4l`).
   - Export `Status` and `UnknownStatus` under `kodecs_nvenc::cuda`.
   - Expose `kodecs_nvenc::decode::load() -> Result<(), LoadError>` (calling
     `cuvid::Api::get().map(|_| ())`) and `encode::load() -> Result<(), LoadError>`
     for symmetric driver probing.
   - Remove `Chroma` and `decode::Config::{chroma, bit_depth}` (removing the
     now-trivial `caps::check_format` branch while keeping the driver bitstream
     sequence-callback check for 8-bit 4:2:0 streams).

2. **Validated config and `Pinned` types (`kodecs-nvenc/src/encode/config.rs`, `src/encode.rs`, `src/cuda.rs`)**:
   - Update `Framerate` to `NonZeroU32` fields, `Rate::{Constant, Quality}` to
     `NonZeroU32` bitrate/buffer and a validated `1..=51` quality level (e.g.
     `QualityLevel::new(u8) -> Result<Self, Error>`), `Encoder::set_bitrate` to
     take `NonZeroU32`, and `Qp` to validated constructors (`Qp::default()`,
     `Qp::new(min: Option<u8>, max: Option<u8>) -> Result<Self, Error>`) with
     read-only accessors.
   - Update `cuda::Pinned::new(cuda, size: Size)` to validate `size.check_nv12()`,
     store `size: Size` with `Pinned::size(&self) -> Size`, and allocate the exact
     packed NV12 byte count (`size.width * size.height * 3 / 2`), comparing
     `host.size == self.size` in `check_pinned`.

3. **Docs, migration guide, downstream check, and verification**:
   - Add the next breaking-release migration section to
     `kodecs-nvenc/MIGRATE.md` and update `kodecs-nvenc/README.md`,
     `kodecs-nvenc/src/lib.rs`, tests, and root `llms.txt`.
   - Per `AGENTS.md`, verify `moq-dev/moq`'s `moq-video` compiles cleanly against
     the new surface (checking `rs/moq-video/src/decode/backend/nvdec.rs`,
     `encode/backend/nvenc.rs`, `frame/cuda.rs`, `gpu/nvidia.rs`) using a
     temporary `[patch.crates-io]` override (never landed in `moq-dev/moq`).
   - Land with a `feat(kodecs-nvenc)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `just miri kodecs-nvenc`,
     clippy, mock tests, and doctests), plus `just nvidia` if an NVIDIA GPU host
     is available (otherwise note the hardware gap in the PR).

## Hosts

- linux - `just miri kodecs-nvenc` and `just ci` run on Linux (plus `just nvidia` on an NVIDIA host when available)

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
- [kodecs-vaapi typed API and shell](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md) - sibling hardware crate privatizing bindings
