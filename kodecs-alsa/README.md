# kodecs-alsa

Linux ALSA PCM streaming, poll descriptors and device enumeration. Call `load()` to probe for libasound.so.2. The crate is empty on other platforms.

The safe wrappers are adapted from alsa-rs 0.11.0 under MIT or Apache-2.0. The crate includes the upstream license notices. [Upstream repository](https://github.com/diwic/alsa-rs)

Only regenerating the checked-in FFI table requires ALSA development headers and bindgen. Run `bindgen.sh` with the path to `alsa/asoundlib.h`.
