# [M] Spike: Tighten kodecs-pipewire's stream and buffer API before MoQ adopts it

## Goal

Implement as a breaking spike and evaluate while and after implementing whether tightening `kodecs-pipewire`'s public API removes the remaining raw-pointer leaks, splits input and output streams/buffers at compile time, and cuts boilerplate before `moq-video` and `moq-audio` first depend on the crate.

Build the full breaking change in a draft PR (no compatibility shims), test it against `moq-video` and `moq-audio`'s PipeWire code through an untracked `[patch.crates-io]` override, report the real before/after diff (net LOC delta, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: fallible `Loop::add_io`/`add_timer`/`Receiver::attach` (blocked on upstream libpipewire in [kodecs-pipewire-fallible-api](/quest/m2/kodecs-pipewire-fallible-api.md)), changing callbacks from `Fn`, deferred teardown (`teardown.rs`), refusing `RT_PROCESS`, or compile-time dequeue checks (unsound per [moq-dev/kodecs#189](https://github.com/moq-dev/kodecs/pull/189)).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike in `m1` now while zero crates depend on `kodecs-pipewire` (`moq-dev/moq`'s [video-pipewire-kodecs](https://github.com/moq-dev/moq/blob/main/quest/parked/video-pipewire-kodecs.md) and [cpal-alsa-runtime](https://github.com/moq-dev/moq/blob/main/quest/parked/cpal-alsa-runtime.md) are still parked), evaluating whether the shape earns its keep before merging or dropping (rejected: dropping; keeping compatibility shims).
- ✅ Split `Stream` at construction into `InputStream` and `OutputStream` (or `Stream<Input>` / `Stream<Output>`), fixing direction in the type so `connect()` takes no `Direction`, `InputProcess::dequeue_buffer()` returns read-only `InputBuffer<'s>` (`datas`, `crop`, `metadata`, `lease`) and `OutputProcess::dequeue_buffer()` returns writable `OutputBuffer<'s>` (`datas`, `data_mut`, `chunk_mut`, `requested`, `lease`), and drop the C-style `D` user-data type parameter on `Stream::add_listener_local()` to match `Core`/`Registry`/`Node` since callbacks are already `Fn` (rejected: keeping one `Stream` with runtime `Direction` and an `enum Buffer<'s> { Input, Output }`).

Changes to build and evaluate:

1. **Remove leaked raw-pointer callbacks** (`kodecs-pipewire/src/stream/mod.rs:907-1035`): delete `control_info`, `io_changed`, `add_buffer`, and `remove_buffer` on the stream listener builder, which still expose `*const crate::sys::pw_stream_control`, `*mut c_void`, and `*mut crate::sys::pw_buffer` despite [moq-dev/kodecs#494](https://github.com/moq-dev/kodecs/pull/494) making `sys` private.
2. **Make `init()` internal and run `pw_init` on every library load path** (`kodecs-pipewire/src/lib.rs:171-177`, `kodecs-pipewire/src/loader.rs:58-87`, `kodecs-pipewire/src/main_loop/mod.rs:37`): remove the public `init()` function and invoke `pw_init` once whenever the library is successfully opened (covering explicit `load()`/`load_from()` AND the lazy `loader::api()` path used when a caller constructs `MainLoopRc::new(None)` directly without calling `load()`), so `pw_main_loop_new` can never run before `pw_init` and callers no longer need a separate `init()` ceremony.
3. **Direction-typed streams & buffers** (`kodecs-pipewire/src/stream/mod.rs`, `kodecs-pipewire/src/buffer.rs:53-165`):
   - Split input vs output at stream creation (`InputStream` / `OutputStream`, or typed `Stream<Input>` / `Stream<Output>`), removing the runtime `writable: bool` field on `Buffer` and the `Direction` argument on `connect()`.
   - Split `Buffer<'s>` into read-only `InputBuffer<'s>` (no `data_mut` / `chunk_mut` / `requested`) and writable `OutputBuffer<'s>` (no `crop`, exposes `data_mut`, `chunk_mut`, `requested`). Both support `lease(self)`.
4. **Tighten stream setup & listener ergonomics** (`kodecs-pipewire/src/stream/mod.rs`):
   - Replace `add_local_listener_with_user_data<D>` / `add_local_listener<D>` with closure-capturing `add_listener_local()` (matching `Core` and `Registry`), making `register()` infallible (it already always returned `Ok`).
   - Change `connect()` and `update_params()` parameter slices from `&mut [&Pod]` to `&[&Pod]` (converting internally for the C FFI pointer array).
   - Type `param_changed`'s parameter id with `spa::param::ParamType` instead of raw `u32`.
   - Group `connect`'s 4 arguments (`id`, `flags`, `params`, plus any stream options) into a `Connect` config struct with sensible defaults.
5. **Verify & evaluate**:
   - Run `nix develop --command just ci` and `just miri` over the mock suite, and verify `moq-video` (`rs/moq-video/src/capture/pipewire.rs`) and `moq-audio` (`rs/moq-audio/src/capture/pipewire.rs`) compile cleanly against the new API via an untracked `[patch.crates-io]` override (do not commit the patch).
   - Update `kodecs-pipewire/README.md` / `MIGRATE.md` if approved.
   - Report in the draft PR: net LOC delta (crate + downstream preview), before/after call-site diffs, bug classes eliminated, and any friction hit during implementation (e.g., whether splitting `InputStream`/`OutputStream` duplicates listener or setup code in awkward ways), then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Hosts

- linux

## Related

- [Return errors from loop sources](/quest/m2/kodecs-pipewire-fallible-api.md) - separate post-libpipewire-fix quest
