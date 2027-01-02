# kodecs-alsa

Linux ALSA PCM streaming, poll descriptors and device enumeration. The crate is empty on other platforms.

Call `load()` to probe for `libasound.so.2`. To select a trusted, ABI-compatible
library at a specific path, call the unsafe `load_from(path)` first. The process
caches the first selection even if loading fails.

Open `PlaybackConfig::<i16>` or `CaptureConfig::<i16>` for a direct typed stream,
or use `PlaybackBuilder` and `CaptureBuilder` when format probing is needed. A
configuration owns its hardware parameters until `install()` returns a configured
stream. Playback streams expose `write`, capture streams expose `read`, and
`stream.poll_fds()` owns the exact descriptor set used for `poll(2)`.
See the [migration guide](MIGRATE.md) for the breaking API changes.

The safe wrappers are adapted from alsa-rs under MIT or Apache-2.0. The crate includes the upstream license notices. [Upstream repository](https://github.com/diwic/alsa-rs)

## Building

The published crate includes the generated Rust and builds offline with plain
Cargo once dependencies are cached. Git builds use Python 3.11+ and the
workspace's pinned `snek` to fetch verified MIR or use a locally proven copy.
Run `nix develop --command just rattle-check` before building from Git.

The generated PCM core supports 32-bit and 64-bit Linux. It requires matching
alignment for `u64` and `f64` (4 or 8 bytes on 32-bit, 8 bytes on 64-bit).
32-bit x86 requires SSE2. The Linux gate tests the generated Rust and mock
driver under Miri on x86-64 and Armv7.

## Upstream

Adapted from alsa-rs 0.11.0
([`f4e5d2be`](https://github.com/diwic/alsa-rs/commit/f4e5d2be8a)). Last checked
on 2026-12-04 through `master` at
[`ffc02b01`](https://github.com/diwic/alsa-rs/commit/ffc02b0173) (0.12.1 plus two
commits), with no published advisories for `alsa` or `alsa-sys`:

| Upstream change | Disposition |
| --- | --- |
| [`72acbe28`](https://github.com/diwic/alsa-rs/commit/72acbe2841), timespec/time64 stack overflow | Already covered: `pcm::Timestamp` reads through a 16-byte buffer that fits both layouts. |
| [`ffc02b01`](https://github.com/diwic/alsa-rs/commit/ffc02b0173), fallible PCM device iteration | Already covered: `ctl::DeviceIter` yields errors. |
| [`62722db3`](https://github.com/diwic/alsa-rs/commit/62722db312), [`ca3c84b8`](https://github.com/diwic/alsa-rs/commit/ca3c84b865), timespec build fixes | Not applicable: the crate does not use libc's `timespec` for ALSA timestamps. |
| UMP and rawmidi changes, `hw_free`, `open_with_flags`, backend type, alsa-sys bumps | Skipped: new API with no consumer, or dependency bumps. |

Only regenerating the checked-in FFI table requires ALSA development headers and bindgen. Run `bindgen.sh` with the path to `alsa/asoundlib.h`.
