# [M] Move kodecs-mpegts's scheduler queues and slot admission into its Rattle core

## Goal

Own `kodecs-mpegts/src/schedule.rs`'s queue state and slot layout (~2,200 lines
of production Rust) in a proven Rattle core, so the Rust `Schedule` only keeps
the `bytes::Bytes` payloads, the caller's completions, errors, and
`std::time::Duration` adapters.

The arithmetic behind it (slot lattice, transport buffers, Bsys, release slots,
unpadded packet order, and PCR insertion) already runs in `schedule.rt`, as do
the crate's clock, health, PSI, PES, descriptor, and packet kernels, all under
`specs/Allows.antt`.

Non-goals: changing the public API or wire behavior, or moving `Bytes` storage
and the `kodecs-h264`/`kodecs-h265` calls out of the shell.

## Plan

1. Keep each unit's metadata (sequence, PID, deadlines, packets sent, frames,
   placement, and copy kind) in a core-owned queue, and name its payload by
   sequence number, so no `Bytes` crosses the boundary.
2. Move what works on that metadata alone: lanes, `Holding`, `Passing`,
   `occupancy`, `hurry`, `longest`, `supersede`, `repeat`, `repeat_si`, and
   `covered`.
3. Move the `padded` and `unpadded` admission loops last. They need a
   termination measure over positions and queued packets, and the core has to
   learn each next packet's PID and payload sizes as units are pushed.
4. Allocate fallibly, and keep the `klaw` models in `src/model/`, the property
   models, and the fuzz replays passing unchanged.
5. Record before/after production Rust lines and
   `just bench main -- -p kodecs-mpegts` in the PR. Its `export` and `burst`
   benchmarks cover these loops.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, and `just bench`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md)
- [rbsp-and-mpegts-scanning-followup](/quest/m2/rattle-advanced-features/rbsp-and-mpegts-scanning-followup.md) - touches `kodecs-mpegts/src/{video,psi}.rt` (open PR `#851`)
