# [M] Trim kodecs-mpegts's public API before 0.1.0

## Goal

`kodecs-mpegts` publishes only types a caller needs, in shapes that can grow
without a breaking release, and moq-mux can adopt it without keeping side queues
or copies of its internals.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Port, trim, and fuzz, then publish 0.1.0 (rejected: publishing now and
  breaking in 0.2.0). Waiting costs moq-dev/moq nothing, since the
  [missing fixes](/quest/m1/kodecs-mpegts/port-fixes.md) already block its adoption.

From the 2026-12-21 audit:

- 75 public types carry six `#[non_exhaustive]` attributes. Add it to error
  enums, configs, and returned events and items. Leave closed sets from the
  specification exhaustive.
- Make `release_clock` generic over a payload the caller attaches to each object,
  as [moq-dev/moq#12261](https://github.com/moq-dev/moq/pull/12261) needs.
- Use `Pid` wherever a raw `u16` PID is public, and typed times in place of
  `u128` nanoseconds.
- Stop exposing `psi::CRC`, a third-party type.
- Keep the six modules flattened into the root by `pub use module::*` as modules
  instead.
- Make private what has no caller in moq-mux's adapters: `Demux::cursor`, `peek`,
  and `pat_reader`, `health::PTS_LIMIT`, `STAGING_UNITS_MAX`, and `Pes::into_data`.

Check each removal against `rs/moq-mux/src/container/ts` on moq-dev/moq's `main`,
and build its adapters against this branch with an untracked patch before
finishing. That build is the test of the API.

## Related

- [Port MoQ's fixes](/quest/m1/kodecs-mpegts/port-fixes.md) - touches the same modules
