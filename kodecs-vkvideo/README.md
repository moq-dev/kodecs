# kodecs-vkvideo

H.264 and H.265 encoding through Vulkan Video on Vulkan 1.3 drivers.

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

`just vkvideo` exercises both codecs on an AMD RX 9070 (PCI `1002:7550`) with Mesa RADV 26.3.2.
H.264 is available across vendors. H.265 is limited to that device ID on RADV 26.3.2 or later
because Vulkan cannot report the transform depths the encoder uses, which AMD's firmware fixes. Wrong depths can silently corrupt
predicted pictures even when the driver accepts and returns the requested parameters.

When asked for H.265, `Device::open` skips unverified devices and returns `Error::Unsupported`
if none qualify. `Encoder::new` also rejects a driver that changes the verified depths.
