# Migrating kodecs-alsa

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
