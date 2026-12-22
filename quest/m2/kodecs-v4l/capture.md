# [M] A V4L2 capture stream that only captures

## Goal

A `kodecs-v4l` camera stream cannot be opened on a queue that does not capture, given
zero buffers, or asked for a timeout it silently changes, and a frame is only the
bytes the driver wrote.

## Plan

- `Stream::new(dev, buffers: NonZeroU32, timeout: Option<Duration>)` replaces
  `with_buffers`, which takes any of 14 buffer types and works with a few. `None`
  waits forever, which `set_timeout` cannot restore once changed. A timeout under a
  millisecond rounds up instead of becoming a poll of zero.
- `next_frame` returns the frame's `bytesused` instead of the whole mapping, whose tail
  holds an older frame. Check which drivers report zero for raw formats, and use the
  format's size for those.
- `Capture` has one implementer, so its methods move onto `Device`. That also drops the
  import every caller needs.
- Delete what nothing uses: `memory::Memory`, public `Handle::poll`, `v4l2::open`,
  `Stream::stop`, and the buffer types no queue here supports. Check each against
  moq-video first.

Keep: no requeue after a timeout, `STREAMOFF` after a failed start, unmapping before
the buffers are freed, and one stream per queue.

Test on vivid with `just v4l2`. This breaks the public API, so it lands with a `!`
title.

## Hosts

- linux

## Related

- [Damaged frames](/quest/m1/kodecs-v4l-damaged-frames.md) - fixes `next_frame` first
