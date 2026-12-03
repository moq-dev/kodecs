# Migrating kodecs-v4l

How to update your code for each breaking change, newest first.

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
