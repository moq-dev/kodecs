# [S] Fix kodecs-v4l ioctl ABI UB, fd/index safety, and non-Linux deps

## Goal

Fix `kodecs-v4l`'s variadic `syscall(SYS_ioctl, ...)` ABI bug, close its fd
leak and driver-index panic hazards, and stop pulling its Linux dependencies on
macOS and Windows.

## Plan

Implementation:

- **ioctl ABI**: replace `libc::syscall(libc::SYS_ioctl, fd, request, argp)` in
  `kodecs-v4l/src/v4l2/api.rs` (which passes 32-bit `c_int` `fd` and, on musl,
  signed 32-bit `c_int` `request` with bit 31 set to variadic `syscall`) with
  `libc::ioctl(fd, request as libc::Ioctl, argp)` (or explicit `c_long`/`c_ulong`
  widening), and gate or document `_IOC_*` shifts in `kodecs-v4l/src/v4l2/vidioc.rs`
  for non-x86/ARM Linux arches.
- **Safety and driver validation**:
  - Open `/dev/video*` with `libc::O_CLOEXEC` in `kodecs-v4l/src/device.rs`.
  - Return `io::ErrorKind::InvalidData` instead of panicking when a driver
    returns an out-of-bounds `v4l2_buf.index` in
    `kodecs-v4l/src/io/mmap/stream.rs`.
  - Check `V4L2_CAP_DEVICE_CAPS` before reading `cap.device_caps` in
    `kodecs-v4l/src/capability.rs`.
  - Guard `v4l2_buf.m.offset` conversion to `libc::off_t` against 32-bit
    sign-bit truncation in `kodecs-v4l/src/io/mmap/arena.rs`, and restore the
    prior `SIGUSR1` handler in `kodecs-v4l/src/device.rs`'s EINTR test.
- **Dependency gating**: move `[dependencies]` in `kodecs-v4l/Cargo.toml` under
  `[target.'cfg(target_os = "linux")'.dependencies]`.
- Verify with `just ci` and `just v4l2` on Linux (`vivid`), plus unit tests for
  `O_CLOEXEC` (`fcntl(F_GETFD)`), missing `V4L2_CAP_DEVICE_CAPS`, and invalid
  buffer indices.

## Hosts

- linux - V4L2 is Linux-only
