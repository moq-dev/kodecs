# [S] Fix kodecs-v4l device index parsing, musl ioctl test, and expand Miri and fuzzing

## Goal

Fix `kodecs-v4l`'s device-name digit-scraping bug in `context.rs` (which maps
names like `/dev/video-foo1` to the wrong sysfs node), fix the 32-bit musl
`VIDIOC_DQEVENT` test layout assumption, add `isize::try_from` in mmap arena
slicing, expand `just miri kodecs-v4l` beyond `enumerate:: arena:: m2m::`, and
add a fuzz target for V4L2 driver-response validation.

Non-goals: changing `kodecs-v4l` public semver or modifying kernel `vivid`/
`vicodec` setup.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Give `kodecs-v4l` its own focused `m1` quest independent of the other
  Linux FFI crates (rejected: bundling into a multi-crate FFI grab-bag).

1. **Fix `enum_devices` `index()` (`kodecs-v4l/src/context.rs:28-46, 73-78`)**:
   - Strip the exact `"video"` prefix and require all remaining bytes to be
     non-empty ASCII digits (parsed as `usize`) instead of scraping digits from
     anywhere in the filename (`name.chars().filter(char::is_ascii_digit)`),
     preventing files like `/dev/video-foo1` or `/dev/video0_bak2` from
     resolving to `/sys/class/video4linux/video1/name` or `video2`.
2. **Fix 32-bit musl `VIDIOC_DQEVENT` test and `arena.rs` bound (`kodecs-v4l/src/v4l2/vidioc.rs:94-97`, `src/io/mmap/arena.rs:201`)**:
   - Account for 64-bit `time_t` (`size_of::<libc::timespec>() == 16`) on
     32-bit musl 1.2+ in `codes_match_the_header` instead of hardcoding 32-bit
     `time32` sizes unconditionally under `target_pointer_width = "32"`.
   - Validate `isize::try_from(plane.length)` before slicing in
     `io/mmap/arena.rs:201`.
3. **Expand Miri scope and add a fuzz target**:
   - Expand `just miri kodecs-v4l` (`just/gate.just:910`) to cover
     `io::mmap::stream`, `device`, `format`, `capability`, and `timestamp`
     (currently restricted to `enumerate:: arena:: m2m::`).
   - Add a `kodecs-v4l` fuzz target covering driver ioctl response validation
     (`Layout::new`, `Format::from_raw`, `Arena`), wired into
     `.github/fuzz-targets.sh`.
4. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-v4l`, and
     `just v4l2` (if `vivid`/`vicodec` modules are loaded; note any gap in the
     PR per `AGENTS.md`).

## Hosts

- linux - run `just ci` and `just miri kodecs-v4l` (plus `just v4l2` if `vivid`/`vicodec` are available).
