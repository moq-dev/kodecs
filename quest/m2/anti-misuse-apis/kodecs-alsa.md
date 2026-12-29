# [M] Make kodecs-alsa direction-, state-, and format-typed

## Goal

Redesign `kodecs-alsa`'s public PCM, parameter-negotiation, control, and poll
APIs so direction mixups, transfers before hardware-parameter installation,
cross-PCM parameter passing, sample-format/access mismatches, single-config-only
capability queries, `Format::Unknown` sentinels, and `PCM::drop` shadowing are
all unrepresentable at compile time—matching `kodecs-pipewire`'s pre-adoption
API standard before `moq-dev/moq` depends on `kodecs-alsa`.

Non-goals: adding mmap or non-interleaved transfer backends; changing runtime
`dlopen` loading in `loader.rs`; adding async runtime integrations.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Split `PCM` into a two-stage open-negotiation builder (`PlaybackBuilder` ->
  `PlaybackConfig<S>` / `CaptureBuilder` -> `CaptureConfig<S>`) and configured
  streams (`Playback<S>` / `Capture<S>`) parameterized by `S: IoFormat`**,
  deleting the `IO<'_, S>` borrow wrapper and per-loop `io_checked::<S>()` FFI
  query (rejected: keeping a single runtime-`Direction` `PCM` with `io_checked`;
  setting `S::FORMAT` only at `install()` after rate/channel narrowing; adding
  mmap/planar transfer APIs with no consumer).
- ✅ **Commit `Access::RWInterleaved` on open and `S::FORMAT` before any
  rate/channel/period narrowing via `&mut self`**, then commit `snd_pcm_hw_params`
  and nonzero channels when transitioning into `Playback<S>` / `Capture<S>`, and
  expose `can_pause()`, `can_resume()`, `supports_audio_ts_type()`, `channels()`,
  `rate()`, `sw_params()`, and `poll` **only** on configured streams (rejected:
  keeping standalone `&'a PCM`-borrowing `HwParams<'a>`/`SwParams<'a>` with
  `&self` interior mutability, runtime `std::ptr::eq` guards, manual `drop(hw)`,
  and prose warnings against calling `can_pause` before `hw_params`).
- ✅ **Delete `Format::Unknown`, the four unusable `Access` variants, `PCM::drop`
  shadowing, and raw `c_int` `recover`**: remove `Format::Unknown` (which
  previously allowed safe Rust to abort `libasound` in `#595`), remove the
  unusable `Access` enum from the public surface since only `RWInterleaved` has
  safe I/O, rename `snd_pcm_drop` to `abort(&mut self)`, replace `recover(c_int)`
  + `try_recover(Error)` with one typed `recover(&mut self, err: Error, silent: bool)`,
  and use `Option<Duration>` for `wait` and `poll` timeouts instead of raw
  `Option<u32>` / signed `i32` ms (rejected: keeping `Format::Unknown` with
  runtime checks; keeping C-style negative errno `recover`).
- ✅ **Unify device-index types and encapsulate poll descriptors**: make
  `ctl::DeviceIter` yield `Result<u32>` (matching `Ctl::pcm_info(device: u32, ...)`
  after rejecting negative indices as `ENOTSUP`), and replace the raw
  `poll::Descriptors::revents(&self, &mut [libc::pollfd])` length-checked trait
  with an owned `PollFds` buffer sized from the configured stream (still
  exposing `&mut [libc::pollfd]` only for external `poll(2)` loops if needed,
  or providing `PollFds::poll(&mut self, timeout: Option<Duration>) -> Result<poll::Flags>`
  without letting callers pass a mismatched slice length).

### Implementation steps

1. **Direction- and state-typed PCM (`kodecs-alsa/src/pcm.rs`, `src/lib.rs`)**:
   - Introduce sealed direction markers (`PlaybackDir` / `CaptureDir`, or
     concrete `PlaybackBuilder` / `PlaybackConfig<S>` / `Playback<S>` and
     `CaptureBuilder` / `CaptureConfig<S>` / `Capture<S>` over a shared private
     `RawPcm`).
   - Open an unconfigured stream with `PlaybackBuilder::open(name, nonblock)`
     and `CaptureBuilder::open(name, nonblock)` (keeping `Direction` only for
     device enumeration in `ctl` and `device_name::Hint`), which immediately
     allocates `snd_pcm_hw_params_t`, fills `any`, and restricts the space to
     `Access::RWInterleaved`. On the builder, expose only non-mutating format
     probing (`test_format<S: IoFormat>(&self) -> Result<bool>`, plus raw
     `test_raw_format(&self, Format) -> Result<bool>`) and
     `select_format<S: IoFormat>(self) -> Result<PlaybackConfig<S>>` (plus
     convenience `PlaybackConfig::<S>::open(name, nonblock)` /
     `CaptureConfig::<S>::open(name, nonblock)`), so `Access::RWInterleaved`
     and `S::FORMAT` are ALWAYS committed before any rate, channel, period, or
     buffer narrowing.
   - Expose hardware-parameter narrowing methods (`set_rate_resample`,
     `set_channels`, `set_channels_near`, `test_channels`, `channels_bounds`,
     `set_rate`, `set_rate_near`, `test_rate`, `rate_bounds`,
     `set_period_size*`, `set_period_time_near`, `set_periods*`,
     `set_buffer_size*`, `set_buffer_time_near`, and corresponding getters) ONLY
     on `&mut self` of `PlaybackConfig<S>` / `CaptureConfig<S>`, owning its
     `snd_pcm_hw_params_t` internally so cross-PCM mixing is unrepresentable and
     `*_near` setters always narrow within the selected `S::FORMAT`.
   - Add `install(self) -> Result<Playback<S>>` (and `Capture<S>`), which
     verifies `channels >= 1`, installs `snd_pcm_hw_params`, caches `channels`,
     and queries/retains the single-config capabilities (`can_pause`,
     `can_resume`) or exposes `supports_audio_ts_type` on the installed stream.
   - Expose `write(&mut self, samples: &[S]) -> Result<usize>` ONLY on
     `Playback<S>` and `read(&mut self, samples: &mut [S]) -> Result<usize>`
     ONLY on `Capture<S>`, checking only `!samples.len().is_multiple_of(self.channels)`
     (and using `&mut self` on mutating stream controls: `start`, `abort`,
     `pause`, `resume`, `drain`, `prepare`, `reset`, `recover`, `sw_params`).
   - Replace `SwParams<'a>`'s `&self` interior mutability and cross-PCM
     `std::ptr::eq` check with a scoped closure or owned builder tied to
     `&mut self` (`configure_sw(&mut self, f: impl FnOnce(&mut SwParams<'_>) -> Result<()>) -> Result<()>`).
   - Remove `Format::Unknown` (`from_c_int` maps unknown codes including `-1` to
     `Error::unsupported`), remove `Access` from public exports, delete
     `PCM::drop` and `PCM::recover(c_int)`, and take `Option<Duration>` in
     `wait`.

2. **Control indices and poll encapsulation (`kodecs-alsa/src/ctl.rs`, `src/poll.rs`)**:
   - Change `ctl::DeviceIter::Item` to `Result<u32>` (converting via `u32::try_from`).
   - Replace raw `Descriptors::revents(&self, &mut [pollfd])` with a stream-bound
     `PollFds` created from a configured `Playback<S>` / `Capture<S>` (eliminating
     both the `check_installed()` hack for unconfigured rate-plugin div-by-zero
     and the runtime `p.len() != self.count()` check).

3. **Tests, compile-fail guards, docs, and verification**:
   - Add `compile_fail` doctests proving `Playback<i16>` cannot call `read`,
     `Capture<i16>` cannot call `write`, and an unconfigured builder cannot
     transfer or poll.
   - Update `kodecs-alsa/src/pcm/test.rs`, `kodecs-alsa/MIGRATE.md`,
     `kodecs-alsa/README.md`, `kodecs-alsa/src/lib.rs` doctests, and root
     `llms.txt` if needed. Land with a `feat(kodecs-alsa)!:` commit title
     (leaving `Cargo.toml` version to `release-plz`).
   - Run `nix develop --command just ci` (including `just miri kodecs-alsa` and
     `just test-host`).

## Hosts

- linux - `kodecs-alsa` is Linux-only and runs `just miri kodecs-alsa` and `just test-host`

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
