# kodecs-pipewire

Linux PipeWire streaming, registry, and SPA types. Call [`load()`](https://docs.rs/kodecs-pipewire/latest/kodecs_pipewire/fn.load.html) to probe for `libpipewire-0.3.so.0`. Loading also invokes `pw_init`, so there is no separate initialization call. The crate opens PipeWire at runtime instead of linking. To use a library at a specific path, call the unsafe `load_from(path)` first. The process keeps its first selection, so a later call with a different path fails. The crate is empty on other platforms.

The client is a trimmed fork of pipewire-rs and libspa under MIT. The crate includes the upstream license notice. [Upstream repository](https://gitlab.freedesktop.org/pipewire/pipewire-rs)

## Stream API

Streams have a fixed direction at construction. Use [`InputStream`](https://docs.rs/kodecs-pipewire/latest/kodecs_pipewire/stream/type.InputStream.html) for capture and [`OutputStream`](https://docs.rs/kodecs-pipewire/latest/kodecs_pipewire/stream/type.OutputStream.html) for playback. Pass connection options as a [`Connect`](https://docs.rs/kodecs-pipewire/latest/kodecs_pipewire/stream/struct.Connect.html) value and include `..Default::default()` so new options can be added without breaking callers.

The typed listener API provides a pointer-free [`remove_buffer`](https://docs.rs/kodecs-pipewire/latest/kodecs_pipewire/stream/struct.ListenerLocalBuilder.html#method.remove_buffer) callback. It runs once for each buffer removed, including disconnect and destroy, and can run while the stream remains `Streaming`. The buffer lease is invalid before the callback, so callbacks should be idempotent. Re-entering the loop, calling `CoreRc::roundtrip`, or calling `Stream::trigger_process` from this callback panics while PipeWire is clearing buffers.

See [MIGRATE.md](MIGRATE.md) for the 0.2 to 0.3 migration guide.

## Upstream

Forked from pipewire-rs 0.10.1
([`70b20f09`](https://gitlab.freedesktop.org/pipewire/pipewire-rs/-/commit/70b20f096b)).
Last checked on 2026-12-04 through `main` at
[`8f8e2212`](https://gitlab.freedesktop.org/pipewire/pipewire-rs/-/commit/8f8e22120d),
with no published advisories for `pipewire` or `libspa`. The three later commits
wrap `pw_stream_get_nsec`, add video color enums (taken here), and fix a build-time
`type-info.c` check. None is a fix to the forked code.

These parts no longer follow upstream, so read its changes to them and apply any fix by hand:

- **Raw bindings**: private, with no `as_raw`, `from_raw`, or raw buffer access to a C object. The
  numeric IDs that `VideoFormat` and the like wrap still convert.
- **Callbacks and teardown** (`listener.rs`, `teardown.rs`): one registration type, and objects
  dropped in a callback are destroyed after it.
- **Main loop and channel** (`loop_`, `main_loop`, `channel.rs`): the creating thread owns the loop
  until it drops, and the channel is an eventfd.
- **Stream buffers** (`stream`, `buffer`, `spa/buffer`): dequeued only in `process`, and kept past it
  only as a `Lease`.
- **PODs**: Rattle checks lengths, padding, nesting, typed payloads and format negotiation. Rust owns the aligned storage and public values. The lease table and cursor image bounds also run in Rattle. Git builds use the pinned development shell. The published crate contains generated Rust and builds with Cargo alone.
- **Loading** (`loader.rs`): `libpipewire` is opened at runtime.

Only regenerating the checked-in FFI definitions requires PipeWire development headers and bindgen. Run `bindgen.sh` with the include directory holding `spa-0.2` and `pipewire-0.3`.
