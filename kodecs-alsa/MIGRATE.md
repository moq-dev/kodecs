# Migrating kodecs-alsa

## Building with the Rattle PCM core

The public PCM API is unchanged. Git checkouts now need the workspace's
Python and `snek` tools. See [Building](README.md#building) for setup and
the alignment and SSE2 requirements of the generated Rust.

## kodecs-alsa 0.3 -> 0.4

The PCM API is direction-, format- and state-typed.

- Replace `PCM::open(name, direction, nonblock)` with
  `PlaybackConfig::<S>::open(name, nonblock)` or
  `CaptureConfig::<S>::open(name, nonblock)`.
- For probing, use `PlaybackBuilder::open` or `CaptureBuilder::open`, then
  `test_format` or `test_raw_format` and `select_format::<S>`.
- Hardware setters now take `&mut self` on `PlaybackConfig<S>` or
  `CaptureConfig<S>`. Call `install()` once negotiation is complete.
  It consumes the config and returns a prepared stream. Read `channels()`,
  `rate()`, `can_pause()`, `can_resume()` and `supports_audio_ts_type()` there.
- `Playback<S>::write` and `Capture<S>::read` accept only the direction's
  sample type and are available after installation. Replace
  `io_checked::<S>()?.writei(samples)` with `write(samples)`, and likewise
  `readi` with `read`. Both return frame counts.
- `PCM::drop` is `Stream::abort`, and recovery takes `Error` through
  `Stream::recover`. `try_recover` and raw negative errno recovery are gone.
- `wait` and `poll` take `Option<Duration>` instead of millisecond integers.
- `SwParams` is configured with `stream.configure_sw(|params| { ... })`, which
  prevents parameters from being passed to another stream.
- `Format::Unknown`, `Access` and `poll::Descriptors` were removed. Use the
  interleaved sample type and `stream.poll_fds()?.poll(timeout)`. For external
  loops, poll `fds.as_mut_slice()` and then call `fds.revents()` on the same buffer.

`ctl::DeviceIter` now yields `Result<u32>`, matching `Ctl::pcm_info`'s device
index type.

## kodecs-alsa 0.2 -> 0.3

`Error` is now `#[non_exhaustive]`. Add a wildcard arm to exhaustive matches.
`Error::Alsa` uses `core::ffi::c_int` for the errno. Its type and value are unchanged,
so you can drop `libc` if you used it only to name that type.

## kodecs-alsa 0.1 -> 0.2

0.2 trims the API to the `&CStr` constructors, returns errors instead of panicking on an
enum value it doesn't know, and hides `libloading` behind `LoadError`.

### Constructors take `&CStr`

The `&str` duplicates are gone, along with `impl From<NulError> for Error`, which only they
used:

- `PCM::new(name, dir, nonblock)` is `PCM::open(name, dir, nonblock)`, taking a `&CStr` such as
  `c"default"` or `&CString::new(name)?`.
- `Ctl::new(name, nonblock)` is `Ctl::open(name, nonblock)`, taking a `&CStr`.
- `HintIter::new_str(card, iface)` is `HintIter::new(card, iface)`, taking a `&CStr`.

Map a `NulError` from `CString::new` to your own error.

### Readers that can fail

`PCM::state`, `Status::get_state`, and `Info::get_stream` return `Result`, with
`Error::Alsa(func, ENOTSUP)` for a value libasound returns that the crate doesn't know. They
used to panic. Add `?`.

### Removed

- `Direction::input()` and `Direction::output()`: use `Direction::Capture` and
  `Direction::Playback`.
- `PCM::state_raw()`, with no replacement; `PCM::state()` covers every known state.
- The `config` module (`update`, `update_free_global`), with no replacement.
  `update_free_global` was unsound to call while another thread used ALSA.

### `LoadError` is opaque

`LoadError` is a `Clone + Debug + Display + Error` struct instead of
`Arc<libloading::Error>`, so `libloading` is not part of the API. Read it through `Display`,
which names the library and the loader's cause.
