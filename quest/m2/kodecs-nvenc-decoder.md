# [L] Move moq-video's NVDEC decoder into kodecs-nvenc

## Goal

`kodecs-nvenc` has a safe NVDEC decoder that takes H.264, H.265, and AV1 access units
and returns decoded pictures on the GPU or copied out. moq-video uses it and keeps no
unsafe CUDA or NVDEC code of its own.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Move both NVDEC and [V4L2 memory-to-memory](/quest/m2/kodecs-v4l/m2m.md)
  (rejected: NVDEC only; neither). Unsafe driver code belongs in the crates that
  test it with mocks, Miri, and hardware.

Start from `rs/moq-video/src/decode/backend/nvdec.rs` (887 lines) and
`nvdec/nvidia.rs`. `kodecs-nvenc` already depends on `cudarc` and binds the NVDEC
symbols except `cuvidReconfigureDecoder`, which moq-video loads itself. Add it to
`cuvid::Api`.

- Keep only the decoder: session, parser callbacks, surface mapping, and the copy
  into the [encoder's](/quest/m2/kodecs-nvenc-encoder.md) `cuda::Buffer`. MoQ's frame
  types, backend selection, and error mapping stay in moq-video.
- Follow the crate's encoder for ownership, thread confinement, and drop order, and
  add its mock-driver seam so Miri covers the callbacks. A panic must not unwind
  into the driver.
- Bring what moq-video's version has gained: reuse of output buffers, reconfiguring on a
  size change instead of reopening, one cached capability query per codec, and a new
  parser after the end of a stream.
- Return pictures with their timestamp tag, in output order, and surface a refused
  profile or size when the decoder is created rather than at the first picture.
- Decode the in-scope ITU H.264 streams bit-exact in `just nvidia`, listing any the
  hardware does not support.

Develop it against moq-video through an untracked patch, then publish, then bump
moq-video, which is a separate change in moq-dev/moq. MoQ's parked
[CUDA array quest](https://github.com/moq-dev/moq/blob/main/quest/parked/nvenc-cuda-arrays.md)
would then land here.

## Hosts

- linux - `just nvidia` needs an NVIDIA GPU

## Related

- [Encoder](/quest/m2/kodecs-nvenc-encoder.md) - shares the CUDA buffer type, which whichever lands first adds
- [NVDEC enums](/quest/m2/kodecs-nvenc-cuvid-enums.md) - makes the structs this reads safe
- [Nightly NVIDIA tests](/quest/m1/nightly-nvidia.md) - runs its hardware tests
