#![cfg_attr(
	not(target_os = "linux"),
	doc = "Linux ALSA PCM streams and device enumeration, available only on Linux."
)]
#![cfg_attr(
	target_os = "linux",
	doc = r#"Linux ALSA PCM streams and device enumeration.

libasound is loaded at runtime. Call [`load`] to probe for it, or the unsafe [`load_from`]
to pick a path first. Enumerate devices with [`card::Iter`], [`ctl::DeviceIter`] and
[`device_name::HintIter`].

Open [`PlaybackConfig`] or [`CaptureConfig`] with a native [`pcm::IoFormat`]. If you
need to probe formats first, use [`PlaybackBuilder`] or [`CaptureBuilder`].
[`pcm::Config::install`] chooses a single configuration and returns a prepared
[`Playback`] or [`Capture`] stream.

## Playing one second of stereo silence

```no_run
use kodecs_alsa::{PlaybackConfig, ValueOr};

# fn main() -> kodecs_alsa::Result<()> {
kodecs_alsa::load()?;
let mut config = PlaybackConfig::<i16>::open(c"default", false)?;
config.set_channels(2)?;
config.set_rate_near(48_000, ValueOr::Nearest)?;
let mut pcm = config.install()?;

let silence = vec![0_i16; 2 * pcm.rate() as usize];
let mut pending = &silence[..];
while !pending.is_empty() {
    match pcm.write(pending) {
        // A signal or underrun can cut a write short. Retry the rest.
        Ok(frames) => pending = &pending[2 * frames..],
        Err(err) => pcm.recover(err, false)?,
    }
}
pcm.drain()?;
# Ok(())
# }
```

## Compile-time guarantees

Only the selected direction and sample type can transfer.

```compile_fail,E0599
fn wrong_direction(mut stream: kodecs_alsa::Playback<i16>) {
    stream.read(&mut [0_i16; 2]).unwrap();
}
```

```compile_fail,E0599
fn wrong_direction(mut stream: kodecs_alsa::Capture<i16>) {
    stream.write(&[0_i16; 2]).unwrap();
}
```

```compile_fail,E0308
fn wrong_format(mut stream: kodecs_alsa::Playback<i16>) {
    stream.write(&[0_f32; 2]).unwrap();
}
```

A builder must select a format before narrowing the channel count or rate.
Transfers, poll descriptors and capabilities require installation.

```compile_fail,E0599
fn too_early(mut builder: kodecs_alsa::PlaybackBuilder) {
    builder.set_channels(2).unwrap();
}
```

```compile_fail,E0599
fn too_early(mut builder: kodecs_alsa::PlaybackBuilder) {
    builder.write(&[0_i16; 2]).unwrap();
}
```

```compile_fail,E0599
fn too_early(builder: kodecs_alsa::CaptureBuilder) {
    builder.poll_fds().unwrap();
}
```

```compile_fail,E0599
fn too_early(mut config: kodecs_alsa::CaptureConfig<i16>) {
    config.read(&mut [0_i16; 2]).unwrap();
}
```

```compile_fail,E0599
fn too_early(config: kodecs_alsa::PlaybackConfig<i16>) {
    config.can_pause();
}
```
"#
)]
#![cfg(target_os = "linux")]
#![warn(missing_docs)]

#[expect(clippy::allow_attributes, reason = "bindgen output")]
#[allow(
	non_camel_case_types,
	non_snake_case,
	non_upper_case_globals,
	dead_code,
	unused_imports,
	clippy::all,
	reason = "bindgen output follows the C headers"
)]
mod alsa;

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

mod loader;
use loader::loaded;
pub use loader::{LoadError, load, load_from};

#[macro_use]
mod error;
pub use error::{Error, Result};

macro_rules! alsa_enum {
 ($(#[$attr:meta])+ $name:ident, $static_name:ident [$count:expr], $( $(#[$vattr:meta])* $a:ident = $b:ident),* ,) =>
{
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
$(#[$attr])*
pub enum $name {
$(
    $(#[$vattr])*
    $a = alsa::$b as isize,
)*
}

static $static_name: [$name; $count] =
  [ $( $name::$a, )* ];

impl $name {
    /// Every variant, in declaration order.
    pub fn all() -> &'static [$name] { &$static_name[..] }

    #[expect(clippy::allow_attributes, reason = "some enum expansions use this conversion")]
    #[allow(dead_code, reason = "only enums read back from ALSA need conversion")]
    fn from_c_int(c: ::libc::c_int, s: &'static str) -> Result<$name> {
        Self::all().iter().copied().find(|&x| c == x as ::libc::c_int)
            .ok_or_else(|| Error::unsupported(s))
    }


}

}
}

/// The direction a PCM stream moves samples, replacing ALSA's `PLAYBACK`/`CAPTURE` and
/// `OUTPUT`/`INPUT` constants.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction {
	/// The application writes samples that the device plays.
	Playback,
	/// The device records samples that the application reads.
	Capture,
}

/// ALSA's sub-unit direction for a hardware parameter value: the target lies just below, at, or
/// just above the submitted value.
///
/// The `*_near` setters in [`pcm::Config`] use it to choose among supported values around the
/// target; the exact setters restrict the space to it. Pass [`ValueOr::Nearest`] for the value
/// itself.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValueOr {
	/// Just below the submitted value.
	Less = -1,
	/// The submitted value itself.
	Nearest = 0,
	/// Just above the submitted value.
	Greater = 1,
}

pub mod card;
pub use card::Card;
pub mod ctl;
pub use ctl::Ctl;
pub mod device_name;
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
#[cfg(any(test, feature = "fuzz"))]
mod mock;
pub mod pcm;
pub use pcm::{Capture, CaptureBuilder, CaptureConfig, Playback, PlaybackBuilder, PlaybackConfig};
pub mod poll;

#[cfg(test)]
mod test;
