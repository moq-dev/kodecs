# [S] Fix kodecs-pipewire channel deadlock, soundness gaps, and unreachable set_error

## Goal

Close the remaining pre-publish deadlock, soundness, and API bugs in
`kodecs-pipewire` so 0.1.0 ships without a blocking-pipe main-loop deadlock,
missing NULL checks, inconsistent teardown, or an unreachable `Stream::set_error`.

## Plan

Settled (2026-12-07, `/quest-plan`):

- ✅ Block `kodecs-pipewire` 0.1.0 publish on this quest via `Required` on
  [kodecs-pipewire-trusted-publisher.md](/quest/m1/kodecs-pipewire-trusted-publisher.md)
  (rejected: ship fixes in 0.2.0, which would publish a deadlocking channel and
  force an immediate breaking change to `Stream::set_error`).

Implementation:

- **Non-blocking `channel.rs` wakeup**: replace the blocking `std::io::pipe()`
  read/write in `kodecs-pipewire/src/channel.rs` (`Receiver::attach` reads while
  holding the mutex inside the PipeWire IO callback, and `Sender::send` calls
  blocking `write_all`) with `eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)` or a
  non-blocking pipe with atomic wakeup coalescing. Test burst sends, spurious
  wakeups, and disconnect against the private headless `pipewire` daemon.
- **`Buffer::metadata` NULL check**: guard `self.0.metas.is_null()` beside
  `self.0.n_metas == 0` in `kodecs-pipewire/src/spa/buffer/mod.rs` before
  `slice::from_raw_parts`, matching `Buffer::datas`. Add a unit test with
  `n_metas > 0` and `metas = null`.
- **Consistent deferred teardown**: route `Proxy::drop`
  (`kodecs-pipewire/src/proxy.rs`) and `RegistryBox::drop`
  (`kodecs-pipewire/src/registry/box_.rs`) through `teardown::destroy(...)` when
  dispatching, matching `CoreBox`/`ContextBox`/`StreamBox`/`LoopBox`, and add a
  private-daemon test dropping a `Proxy` and `Registry` from inside their own
  callbacks.
- **Reachable `Stream::set_error`**: change `Stream::set_error` and
  `Stream::set_error_cstr` (`kodecs-pipewire/src/stream/mod.rs`) from
  `&mut self` to `&self` so `StreamRc` callers can invoke them (matching every
  other `Stream` method).
- **Loader errors and docs**: include `libloading`'s `Error::source` detail in
  `LoadError`'s message while keeping `libloading` out of the public API (as
  `kodecs-alsa/src/loader.rs` does), and fix the stale doc comment in
  `kodecs-pipewire/src/lib.rs` claiming `load` takes a path (or expose
  `load_from(path)`).
- **Defensive FFI bounds**: check `values.len()` fits `u32` in
  `Stream::set_control`; validate that `pw_main_loop_get_loop` returns a
  non-null pointer during `MainLoop` construction before calling
  `teardown::add_hook` (keeping `MainLoop::loop_()` and `AsRef<Loop>`
  infallible); and return `None`/`Result` instead of panicking on interior NUL
  bytes in safe wrappers (`Properties::get`, `PropertiesBox`,
  `Metadata::set_property`, `CoreRc::create_object`, `StreamRc::new`) and NULL
  `Data::chunk`.

## Hosts

- linux - PipeWire is Linux-only
