# [M] Port MoQ's MPEG-TS fixes made since the extraction

## Goal

`kodecs-mpegts` carries every pure MPEG-TS fix moq-mux made to its own copy since
the extraction at
[c75d6e17](https://github.com/moq-dev/moq/commit/c75d6e17d43e51429c156193c9ec5fef347131b1),
each with its test. The adoption quest's sync audit in moq-dev/moq then finds
nothing to port.

## Plan

An audit on 2026-12-21 read all 28 later commits to `rs/moq-mux/src/container/ts`.
Six change logic that now lives here:

| MoQ PR | Module | Fault it fixes |
| --- | --- | --- |
| [#12495](https://github.com/moq-dev/moq/pull/12495) | `mux_rate`, read by `health` | Variable-rate video paced by frames is published as a constant rate, so exports report false deadline failures. Reproduced here on all five of its test cadences |
| [#12324](https://github.com/moq-dev/moq/pull/12324) | `schedule` | Leading frames that decode before media zero. Changes what `Slot.pcr` means |
| [#11847](https://github.com/moq-dev/moq/pull/11847) | `schedule` | Audio runs late after the multiplex rate changes |
| [#11923](https://github.com/moq-dev/moq/pull/11923) | `schedule` | `clock_only()` for a program with no streams left |
| [#12313](https://github.com/moq-dev/moq/pull/12313) | `schedule` | `raise_rate()`, so queued tables cannot restore a slower rate |
| [#11737](https://github.com/moq-dev/moq/pull/11737) | `packet::select` | A PMT PID outside 1 to 8190 is accepted |

Rerun `git log c75d6e17..origin/main -- rs/moq-mux/src/container/ts` in
moq-dev/moq first, for anything newer. Its open
[PCR accuracy quest](https://github.com/moq-dev/moq/blob/main/quest/0.22.0/ts-outage-pcr-accuracy.md)
will need the same treatment if it lands. Merge by hand: this crate has scheduler
fixes from [#249](https://github.com/moq-dev/kodecs/pull/249) that MoQ lacks, and
they must survive.

Fix in the same PR, each reproduced here:

- `Schedule::advance` panics if called again after it returned an error, because
  its early returns skip `retire()`. Make the error sticky and say so in its doc.
  Remove the lint exemption that claims this cannot happen.
- `set_buffer` accepts a 188-byte transport buffer. Rounding leaves it one
  nanosecond short of drained, so a placed unit waits forever. Refuse it; real
  buffers hold 480 or 512 bytes.
- `pes.rs` still calls the deprecated `fetch_update`.

Record the MoQ commit this reaches on
[#218](https://github.com/moq-dev/kodecs/issues/218), where the adoption quest
reads it.

## Related

- [Trim the public API](/quest/m1/kodecs-mpegts/api.md) - touches the same modules
