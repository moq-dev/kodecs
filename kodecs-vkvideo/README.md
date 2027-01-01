# kodecs-vkvideo

H.264 and H.265 encoding through Vulkan Video, on any vendor's Vulkan 1.3 driver that has it.

The Vulkan loader is opened at run time, so building needs no SDK, C headers, or shader compiler. A
machine without a loader, or without a device that encodes the codecs asked for, gets
`Error::Unsupported` naming why each device was refused. Nothing falls back to software.

- `Device::open` picks a GPU, and any number of `Encoder`s share it.
- `Encoder::submit_nv12` copies packed or strided 4:2:0 in from the CPU.
- On Unix, `Device::import` takes an external BGRA or RGBA image, as a Vulkan `OPAQUE_FD` or a
  DMA-BUF. `Encoder::submit_imported` scales and converts it on the GPU, and a timeline semaphore
  orders the handoffs without a CPU wait.
- Output is Annex B in decode order, one IDR or P picture per frame, never reordered. Each IDR
  carries its parameter sets.
- `Encoder::set_bitrate` retunes between frames, and a `keyframe` argument cuts.

It does not decode.

## Tested hardware

`just vkvideo` runs the round trips. They pass on an AMD RX 9070 with Mesa 26.3.2. Other drivers are
untested: Vulkan cannot report which H.265 transform hierarchy an encoder uses, and a driver that
neither uses this crate's nor corrects it would produce a corrupt stream.
