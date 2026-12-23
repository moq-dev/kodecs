# Migrating kodecs-v4l

How to update your code for each breaking change, newest first.

## kodecs-v4l 0.3 -> 0.4

`Device` lists what a camera supports, so no caller needs an enumeration ioctl.

- `Capture::enum_formats` is gone. `Device::formats()` returns a lazy iterator of
  `io::Result<Description>`: collect it into an `io::Result<Vec<_>>` for the old
  result, or stop at the first format you want.
- `Device::frame_sizes(fourcc)` and `Device::frame_intervals(fourcc, width, height)`
  replace raw `VIDIOC_ENUM_FRAMESIZES` and `VIDIOC_ENUM_FRAMEINTERVALS` calls.
- `FrameSizeEnum::try_from`, `FrameIntervalEnum::try_from`, and
  `Description::from` no longer convert the kernel's structs; use the listings.

```rust
for size in dev.frame_sizes(FourCC::new(b"MJPG")) {
    println!("{}", size?);
}
```

A `Stream` only captures, and starts when it opens.

- `Stream::new(&dev, buffers, timeout)` replaces `Stream::with_buffers`,
  `set_timeout`, `start`, and `stop`. It captures video only, takes a `NonZeroU32`
  buffer count, and is already streaming; drop it to stop. `Stream` has no state
  parameter, and `StreamState`, `Stopped`, and `Streaming` are gone.
- A `timeout` of `None` waits forever. One under a millisecond waits instead of
  becoming zero, and a signal no longer ends a wait early.
- `next_frame` returns only the frame's bytes, so `Metadata::bytesused` is gone: use
  the slice's length. It returns `Metadata` by value.
- `Device::{format, set_format, params, set_params}` are inherent: drop the
  `video::Capture` import. `video::capture::{Parameters, Modes}` moved to
  `parameters`, and the `video` module is gone.
- `Handle::poll` and `v4l2::open` are gone. Use `libc::poll` and
  `std::fs::OpenOptions` for raw access.
- `Memory`, `buffer::Type`, and `Description::typ` are gone. For raw ioctls, use
  `sys::v4l2_memory_V4L2_MEMORY_MMAP` and `sys::v4l2_buf_type_*`.
- `io::mmap::stream` is private; import `io::mmap::Stream`.

```rust
use std::num::NonZeroU32;
use std::time::Duration;

use kodecs_v4l::io::mmap::Stream;

let buffers = NonZeroU32::new(4).unwrap();
let mut stream = Stream::new(&dev, buffers, Some(Duration::from_secs(1)))?;
let (frame, meta) = stream.next_frame()?;
```

New, and replacing raw ioctls: `m2m` drives hardware codecs, and
`Device::{control, set_control, has_control}` take the controls in `control`.

## kodecs-v4l 0.2 -> 0.3

`io::mmap::Stream` is `Stream<S>`, where `S` is `Stopped` (the default, which
`Stream::with_buffers` returns) or `Streaming`. The `io::traits` module and its
`Stream` and `CaptureStream` traits are gone: drop the `traits::CaptureStream`
import and call the inherent methods.

- `next` no longer starts the stream on first use. Call `start()` on the
  `Stopped` stream, which queues every buffer and runs `VIDIOC_STREAMON`, then
  read frames with `next_frame()` on the `Streaming` stream it returns.
- `start` and `stop` consume the stream. On failure they return the error with
  the stream in its previous state, so you can retry or drop it.
- Dropping a `Streaming` stream runs `VIDIOC_STREAMOFF`.
- `queue` and `dequeue` are no longer public. `next_frame` queues the
  previously returned buffer back before dequeuing the next one.

```rust
use kodecs_v4l::io::mmap::Stream;

let mut stream = Stream::with_buffers(&dev, Type::VideoCapture, 4)?
    .start()
    .map_err(|(err, _)| err)?;
let (buf, meta) = stream.next_frame()?;
```

## kodecs-v4l 0.1 -> 0.2

- Import `Device` and `io::mmap::Stream` directly. The prelude and user-pointer backend are gone. Create a capture stream with `Stream::with_buffers(&dev, buf_type, 4)` for the old default buffer count. Get the handle from `dev.handle()`. A new stream waits indefinitely until you call `set_timeout`.
- Use the raw `sys` and `v4l2::vidioc` interfaces for output queues, user pointers, overlay or DMA buffers, and private buffer types. The high-level `video::Output`, output parameters and `OutputStream` APIs are gone.
- Use `VIDIOC_ENUM_FRAMESIZES` and `VIDIOC_ENUM_FRAMEINTERVALS` to enumerate sizes and intervals. Convert their results with `FrameSizeEnum::try_from` and `FrameIntervalEnum::try_from`. For stepwise sizes, use the reported range and steps directly. `Capture::enum_formats` now propagates ioctl errors other than the end-of-list signal (`EINVAL`).
- `Format` holds width, height, fourcc, stride and image size. Convert a raw pixel format with `Format::from(pix)`. To read or request field order, colour space, quantization, transfer function or pixel-format flags, use `sys::v4l2_pix_format` directly.
- For ordinary device reads and writes, open the device path with `std::fs::OpenOptions`. Get device nodes from `context::enum_devices()`.
- Construct `Timestamp { sec, usec }` directly and handle signed values when converting to a duration or timeval. Use `Parameters::new(Fraction::new(1, fps))` for a frame rate and `std::str::from_utf8(&fourcc.repr)` for a borrowed fourcc string.

## moq-v4l 0.1 -> kodecs-v4l 0.1

`moq-v4l` is now `kodecs-v4l`, published from [moq-dev/kodecs](https://github.com/moq-dev/kodecs).
Replace `moq-v4l = "0.1"` with `kodecs-v4l = "0.1"` in `Cargo.toml` and `moq_v4l::` with `kodecs_v4l::` in code.

Changes since `moq-v4l` 0.1.0:

- `v4l2::open` returns an `OwnedFd` that closes the device when dropped; drop it instead of calling the removed `v4l2::close`.
- `io::mmap::Stream` has no lifetime parameter; write `Stream` for `Stream<'static>`.
- `control`, `Control`, `Device::{query_controls, control, set_control, set_controls}`, and the empty `v4l2::videodev` module are removed ([moq-dev/moq#7459](https://github.com/moq-dev/moq/pull/7459)); set controls through the raw `v4l2` ioctl layer.
- `buffer::Type::VbiCaputre` is spelled `VbiCapture` (still value 4).
