# Migrating kodecs-pipewire

## Loading

`load()` now calls `pw_init` when it opens libpipewire. Remove separate `init()` calls. Lazy constructors also initialize the first successful library load.

## 0.2 to 0.3

`stream::StreamState`, `types::ObjectType`, `spa::pod::{Value, ValueArray, ChoiceValue}`,
and `spa::utils::ChoiceEnum` are now `#[non_exhaustive]`. Add a wildcard arm to
exhaustive matches. Matching `ObjectType::Other(_)` alone won't cover future variants.

The public `control_info`, `io_changed`, and `add_buffer` callbacks are gone. `ALLOC_BUFFERS` is test-only, so application-allocated buffers are no longer supported. `param_changed` receives `ParamType`, `connect` and `update_params` take shared `&[&Pod]` slices, and callbacks no longer receive a user-data argument.

## Streams and listeners

Choose `InputStream` or `OutputStream` when creating a stream. Build connections with `Connect` and add `..Default::default()` for forward compatibility. Listener registration is infallible. Use `add_listener_local()` and keep the returned `StreamListener` alive.

Buffer processing is typed. Input buffers expose read-only capture data, while output buffers expose writable data and chunks. Use `Buffer::lease()` to retain descriptors after the process callback.

Use `ListenerLocalBuilder::remove_buffer(|stream| ...)` when application state needs to know that PipeWire removed a buffer. It fires once per buffer on disconnect, destroy, and other pool changes, including while the stream is still `Streaming`. The buffer's lease is already invalidated. Make callbacks idempotent. Re-entering `Loop::iterate`, `CoreRc::roundtrip`, or `Stream::trigger_process` from this callback panics because PipeWire is inside `clear_buffers`.
