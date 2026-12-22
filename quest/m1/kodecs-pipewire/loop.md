# [M] A PipeWire loop that stays on its thread

## Goal

Every `kodecs-pipewire` callback runs on the thread that owns the loop, on every
supported libpipewire. A `quit` before `run` is honored, and waiting for the daemon
to answer is one call with a timeout.

## Plan

- **Own the loop for its whole life.** `Loop::iterate` enters and leaves on each
  call. Between calls nobody owns the loop, and in libpipewire 1.0 a data thread that
  invokes on it then runs the callback on itself (`loop_invoke` tests
  `impl->thread == 0`), which reaches the abort in `stream/mod.rs`. moq-video already
  enters once by hand, with `unsafe`, for this reason. Enter when a main loop is
  created and leave when it is destroyed, then delete `enter`, `leave`, and
  `iterate_unguarded`. The comment on `Stream::on_main_loop` becomes true.
- **Remember `quit`.** `pw_main_loop_run` sets `running` itself, so an earlier quit is
  lost and `run` never returns. Keep a flag that `run` consumes.
- **`CoreRc::roundtrip(timeout)`** returns once the daemon has answered everything
  sent before it, or with the daemon's error or a timeout. moq-video and moq-audio
  each carry the same 51-line copy. It must not swallow an unrelated `quit`.
- `iterate` returns a `Result` with the number of sources dispatched, not a raw `i32`.
- `add_io` takes `AsFd`, so a closed descriptor cannot be passed. The test of a failed
  source passes -1, which `AsFd` cannot express. Have it add one descriptor twice
  instead, which epoll refuses with `EEXIST`.
- Delete what neither MoQ crate uses: `add_idle`, `add_event`, `LoopRc`, `LoopWeak`,
  `constants`, `deinit`, and the `*_cstr` variants. `MainLoopRc` and `MainLoopWeak`
  stay.

Test with a stream whose producer invokes from its data thread between two `iterate`
calls, on libpipewire 1.0 and the current release. This breaks the public API, so it
lands with a `!` title.

## Hosts

- linux
