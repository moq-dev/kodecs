# [S] Restore what moq-audio needs from PipeWire

## Goal

`kodecs-pipewire` covers moq-audio's PipeWire capture: it can watch clients, link
ports, and load the library from a path a test chooses.

## Plan

The fork was trimmed to what moq-video uses. moq-audio's loopback capture
(`rs/moq-audio/src/capture/pipewire.rs`) also needs:

- `client::{Client, ClientListener}` and `link::Link`, from pipewire-rs 0.10.1, in this
  crate's style and with its teardown rules.
- `unsafe load_from(path)` beside `load()`, as in `kodecs-alsa`, to test a missing or wrong
  library.
- `AudioInfoRaw::set_channels` returns an error above the channel limit instead of
  panicking.

Confirm by building moq-audio's file against this crate with an untracked patch.

## Hosts

- linux
