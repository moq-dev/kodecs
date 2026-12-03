# kodecs-pipewire

Linux PipeWire streaming, registry, and SPA types. Call `load()` to probe for `libpipewire-0.3.so.0`, which the crate opens at runtime instead of linking. The crate is empty on other platforms.

The client is a trimmed fork of pipewire-rs 0.10 and libspa 0.10 under MIT. The crate includes the upstream license notice. [Upstream repository](https://gitlab.freedesktop.org/pipewire/pipewire-rs)

Only regenerating the checked-in FFI definitions requires PipeWire development headers and bindgen. Run `bindgen.sh` with the include directory holding `spa-0.2` and `pipewire-0.3`.
