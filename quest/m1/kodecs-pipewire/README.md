# [S] Hide kodecs-pipewire's raw bindings

## Goal

moq-video and moq-audio can capture and play through `kodecs-pipewire` without
`unsafe` or raw bindings, and the crate's `sys` module is private.

## Plan

moq-dev/moq still builds on upstream `pipewire`, and its ports
([video](https://github.com/moq-dev/moq/blob/main/quest/0.22.x/video-pipewire-kodecs.md),
[audio](https://github.com/moq-dev/moq/blob/main/quest/0.22.x/cpal-alsa-runtime.md))
waited only for this crate to be published, which it now is. Nothing on crates.io
depends on it, so breaking it is free until those ports land. That puts this in `m1`.

Decided 2026-12-22 (maintainer, `/quest-plan`):

- ✅ Diverge from pipewire-rs where it helps (rejected: only adding to upstream's
  API, to keep fixes easy to port). `upstream-sync` still reads upstream's changes,
  and applies them by hand where the code has moved.
- ✅ Hide the raw bindings once the safe API covers MoQ (rejected: keeping them
  public as an escape hatch).

After the children land, build both MoQ crates' PipeWire code against this one with
an untracked patch. Add what they still reach into `sys` for, then make `sys`
private with the `as_raw` and `from_raw` functions that expose it. Say in
`README.md` which parts no longer follow upstream.

Keep as they are: callbacks as `Fn`, deferred destruction (`teardown.rs`), the refusal
of a stream on a data loop, and the run-time check on dequeuing. A compile-time one was
unsound ([moq-dev/kodecs#189](https://github.com/moq-dev/kodecs/pull/189)).

## Hosts

- linux

## Related

- [Return errors from loop sources](/quest/m2/kodecs-pipewire-fallible-api.md) - waits on libpipewire
