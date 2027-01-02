# kodecs-vkvideo

H.264 and H.265 encoding and decoding through Vulkan Video on Vulkan 1.3 drivers.

The Vulkan loader is opened at run time, so building needs no SDK, C headers, or shader compiler. A
machine without a loader, or without a device that supports the requested operations, gets
`Error::Unsupported` naming why each device was refused. Nothing falls back to software.

- `Device::open` picks a GPU, and any number of `Encoder`s share it.
- `Encoder::submit_nv12` copies packed or strided 4:2:0 in from the CPU.
- On Unix, `Device::import` takes an external BGRA or RGBA image, as a Vulkan `OPAQUE_FD` or a
  DMA-BUF. `Encoder::submit_imported` scales and converts it on the GPU, and a timeline semaphore
  orders the handoffs without a CPU wait.
- Output is Annex B in decode order, one IDR or P picture per frame, never reordered. Each IDR
  carries its parameter sets.
- `Config::queue_depth` / `Config::with_queue_depth` configures how many submitted pictures may
  wait in flight (defaulting to `Encoder::MAX_IN_FLIGHT`, 2), bounded only by driver allocation
  limits and available device/host memory.
- `Encoder::set_bitrate` retunes between frames, and a `keyframe` argument cuts.

## Decoding

`Device::open_for` takes separate encode and decode codec lists. An empty list skips
that direction. `Device::open` still requests encoding only.

```rust,no_run
use kodecs_vkvideo::{Codec, Decoder, Device, DeviceSelect, Error};

fn decode(units: impl Iterator<Item = (u64, Vec<u8>)>) -> Result<(), Error> {
    let device = Device::open_for(&DeviceSelect::Auto, &[], &[Codec::H265])?;
    let mut decoder = Decoder::new(&device, Codec::H265)?;
    for (timestamp, annex_b) in units {
        for frame in decoder.decode(&annex_b, timestamp)? {
            println!("{}x{} at {}", frame.width, frame.height, frame.timestamp);
        }
    }
    for frame in decoder.flush() {
        println!("{}x{} at {}", frame.width, frame.height, frame.timestamp);
    }
    Ok(())
}
```

Pass one Annex B access unit at a time, starting with parameter sets and an IDR
(H.265 also accepts a random access IRAP). Parameter sets may arrive separately.
Each call waits for GPU readback and returns zero or more pictures in display
order. The shared `kodecs-h264` and `kodecs-h265` DPBs retain the original
timestamps through B-picture reordering and cuts. `flush()` releases the tail.
`DecodedFrame::data` holds tightly packed NV12 cropped to the visible rectangle,
including left and top offsets.

The decoder takes progressive 8-bit 4:2:0 H.264 Baseline, Main or High and H.265 Main.
It decodes the base layer of layered streams. It rejects H.264 frame number gaps,
data partitioning, redundant or switching slices, HEVC profile extensions, and
slices outside increasing address order. A codec allocation failure
(`Error::OutOfMemory`) leaves the stream unchanged. Other errors discard all
delayed frames and reference state. Restart with the parameter sets and a
random access picture. Headers and references are checked on the CPU. Entropy
decoding runs only on the GPU. On queues without result-status queries, including
the tested RADV device, the driver cannot report every damaged slice payload.

Decode requires Vulkan 1.3, timeline semaphores, synchronization2, the requested
video decode extensions, and optimal NV12 with transfer-source support.
Drivers can expose separate output and DPB images or require coincident output.
Both modes are covered by the scripted driver.

## Portable core

The Rattle core validates configuration and NV12 layouts, builds Standard Video
headers, and schedules pictures and external image handoffs. It uses the
H.264 and H.265 cores directly. Rust owns the Vulkan objects, commands, and
pixel buffers. Published archives include the generated Rust and build with
Cargo alone.

## Tested hardware

`just vkvideo` exercises both codecs on an AMD RX 9070 (PCI `1002:7550`) with Mesa RADV 26.3.2.
Decode on other vendors is untested. The hardware tests compare cropped output and
reordered timestamps against the workspace decoders and pixels against FFmpeg
with Vulkan synchronization validation enabled.

H.265 **encoding** is limited to that device ID on RADV 26.3.2 or later
because Vulkan cannot report the transform depths the encoder uses, which AMD's firmware fixes. Wrong depths can silently corrupt
predicted pictures even when the driver accepts and returns the requested parameters.

When asked to encode H.265, `Device::open` skips unverified devices and returns `Error::Unsupported`
if none qualify. `Encoder::new` also rejects a driver that changes the verified depths.
