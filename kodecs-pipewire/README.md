# kodecs-pipewire

Linux PipeWire streaming, registry, and SPA types. Call `load()` to probe for `libpipewire-0.3.so.0`, which the crate opens at runtime instead of linking. To use a library at a specific path, call the unsafe `load_from(path)` first. The process keeps its first selection, so a later call with a different path fails. The crate is empty on other platforms.

The client is a trimmed fork of pipewire-rs and libspa under MIT. The crate includes the upstream license notice. [Upstream repository](https://gitlab.freedesktop.org/pipewire/pipewire-rs)

## Upstream

Forked from pipewire-rs 0.10.1
([`70b20f09`](https://gitlab.freedesktop.org/pipewire/pipewire-rs/-/commit/70b20f096b)).
Last checked on 2026-12-04 through `main` at
[`8f8e2212`](https://gitlab.freedesktop.org/pipewire/pipewire-rs/-/commit/8f8e22120d),
with no published advisories for `pipewire` or `libspa`. The three later commits
wrap `pw_stream_get_nsec`, add video color enums, and fix a build-time
`type-info.c` check. None is a fix to the forked code.

Only regenerating the checked-in FFI definitions requires PipeWire development headers and bindgen. Run `bindgen.sh` with the include directory holding `spa-0.2` and `pipewire-0.3`.
