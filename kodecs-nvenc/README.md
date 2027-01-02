# kodecs-nvenc

Rust bindings for the NVIDIA Video Codec SDK (NVENC + NVDEC). The bindings
originally shipped as `moq-nvenc` for [moq-video](https://crates.io/crates/moq-video)'s
hardware encoding and decoding on Linux. See the [migration guide](MIGRATE.md)
when upgrading from `moq-nvenc`.

This is a fork of [`nvidia-video-codec-sdk`](https://github.com/ViliamVadocz/nvidia-video-codec-sdk)
(MIT, Copyright Viliam Vadocz), trimmed to a single mode: it always dlopens the
driver libraries at runtime (`libnvidia-encode` for NVENC, `libnvcuvid` for
NVDEC). Builds need neither the CUDA toolkit nor the driver libraries.

```rust,no_run
use std::{num::NonZeroU32, sync::Arc};

use kodecs_nvenc::cuda;
use kodecs_nvenc::encode::{Codec, Color, Config, Encoder, Force, Framerate, Profile, Rate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cuda = cuda::open(0)?;
    let size = cuda::Size::new(1280, 720);
    let rate = Rate::Constant { bitrate: NonZeroU32::new(3_000_000).unwrap(), buffer: NonZeroU32::new(300_000).unwrap() };
    let config = Config::new(Codec::H264(Profile::High), size, Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()), rate, Color::BT709);
    let mut encoder = Encoder::open(&cuda, &config)?;
    let mut input = cuda::Buffer::new(&cuda, size)?;
    let nv12 = vec![128; 1280 * 720 * 3 / 2];
    input.upload(&nv12)?;
    encoder.submit(Arc::new(input), Force::None)?;
    let mut access_unit = Vec::new();
    let encoded = encoder.receive(&mut access_unit)?.expect("a picture was submitted");
    assert!(encoded.keyframe);
    Ok(())
}
```

`encode::Encoder` turns 8-bit NV12 `cuda::Buffer`s into H.264, H.265, or AV1 (Main
profile, low-overhead OBUs, requiring an Ada or newer GPU). Every keyframe carries its
parameter sets or AV1 sequence header OBU. There are no B pictures or lookahead, so no
picture waits for a later one. Optional quantizer bounds use `Qp::new` (1..=51) for H.264
and H.265 and `Qp::av1` (0..=255, nonzero ceiling) for AV1, sent to NVENC unchanged; wrong-scale
bounds are refused with `encode::Error::Invalid` before opening a session. A GPU that cannot do
what `Config` asks says why—such as refusing `Codec::Av1` with `encode::Error::Unsupported` on
pre-Ada GPUs, or reporting the smallest size it encodes.

`submit` starts a picture and `receive` blocks until the oldest is ready. To keep several
pictures in flight, raise `Config::queue_depth` above one and receive a picture whenever
the queue fills. After the last submission, call `receive` until it returns `None`. Waiting
until the queue fills holds completed pictures, so latency-sensitive callers should receive sooner
or use a smaller queue depth. The driver can still split H.265 or AV1 pictures across multiple NVENC engines.

`decode::Decoder` takes H.264, H.265, and AV1 access units and returns 8-bit NV12
`cuda::Buffer`s, in output order. They stay on the GPU: `Encoder::submit` takes one
without a copy, and `Buffer::download` copies one out. NVDEC's parser reports no left
or top cropping, so pictures keep those columns and rows.

Both return an error, never panic, on a host without the driver. Only Linux loads it;
builds for other targets keep the API and report it missing. The raw `sys` and dynamic
`cuvid` bindings are private. Use `encode::load` or `decode::load` to probe a driver
without opening a context.

The `sys` bindings are generated with bindgen from the vendored headers
(`src/sys/headers/`) by `src/sys/linux_sys/bindgen.sh`, which downloads the
CUDA header the NVDEC ones include.

## Upstream

Last checked on 2026-12-04: upstream `master` at
[`88c2ca67406a5087ac117758d0f375d73441c040`](https://github.com/ViliamVadocz/nvidia-video-codec-sdk/commit/88c2ca67406a5087ac117758d0f375d73441c040)
(2026-03-31), the base of the vendored `dynamic-loading` branch. Upstream
has no commits since that baseline and no
[published security advisories](https://github.com/ViliamVadocz/nvidia-video-codec-sdk/security/advisories),
so there are no wrapper fixes to port. Video Codec SDK 13.1 is still
NVIDIA's latest release.

The vendored encoder header targets NVENC API 12.1. NVIDIA's
[Video Codec SDK 13.1 release notes](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/read-me/index.html)
and [13.0 release notes](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/read-me/index.html)
were checked against `moq-video`'s consumers:

- AV1 hierarchical B-frames, UHQ iterative encoding, additional profiles and
  multiview support do not serve the current low-latency H.264/H.265/AV1 NV12
  encoder. It disables B-frames and keeps the low-latency tuning's default of
  no lookahead. 8-bit Main AV1 encode is supported on Ada+ GPUs (hardware
  `KODECS_NVENC_REQUIRE_AV1=1 just nvidia` round-trip verification on an Ada+
  GPU and pre-Ada refusal verification on a pre-Ada GPU are pending before
  release); Main10 remains separate work.
- Decode statistics, multiview metadata and sample-app seeking have no current
  consumer in `decode::Decoder`.
- Application-owned CUDA arrays could remove the decoder's device-to-device
  copy before NVENC. This is a candidate for a measured optimization, requiring
  new bindings, surface ownership and synchronization, rather than a small fix.
  See NVIDIA's
  [opaque decode output guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvdec-video-decoder-api-prog-guide/index.html).
- The [removed legacy presets and rate-control modes](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/deprecation-notices/index.html)
  do not affect the encoder's P1 to P7 presets with CBR and VBR. It does not
  request byte-based slices or use the deprecated video-source APIs.

No SDK header update is needed for those current consumers. An API 13.1
upgrade would raise the minimum driver requirement; NVIDIA documents driver
610 or newer for that SDK. The
[NVIDIA security bulletins](https://github.com/NVIDIA/product-security/tree/main/2026)
were also checked: GPU driver fixes belong in the installed driver, which this
crate loads but does not vendor. No applicable vendored-source security fix
was identified; updating headers does not update the driver.

## License

MIT, inherited from upstream. See `LICENSE`.
