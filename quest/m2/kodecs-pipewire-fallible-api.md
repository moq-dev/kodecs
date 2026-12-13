# [S] Return errors where kodecs-pipewire's public API panics

## Goal

[moq-dev/kodecs#294](https://github.com/moq-dev/kodecs/pull/294) denied the
panicking lints in `kodecs-pipewire`, but kept a reasoned `#[expect]` on the
public functions that have no error path to report a failure through:

- `Loop::add_io`, `add_idle`, `add_event`, and `add_timer` panic when
  libpipewire returns no source, which `add_io` does for an fd it cannot poll,
  so a caller's bad fd panics instead of failing.
- Every call into libpipewire before `load` succeeds, such as
  `PropertiesBox::new`, panics in `loaded()`.
- `SpaResult::into_async_result` and `into_sync_result` panic on the other
  kind of success.

Make each return `Result` with a typed `Error` variant and drop its
`#[expect]`. This breaks the public API, so it lands with a `!` title.
