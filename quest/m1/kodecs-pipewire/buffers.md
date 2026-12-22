# [L] Lease PipeWire buffers safely

## Goal

A `kodecs-pipewire` consumer reads a frame's memory, layout, metadata, and DMA-BUF
descriptors, and can keep a DMA-BUF frame past the callback and give it back from any
thread, all in safe code.

## Plan

moq-video's own version is `Dequeued` and `Lease` in `capture/pipewire.rs`, with six
`unsafe` sites, a generation counter, and a channel back to the loop.

- **`Buffer::lease(self) -> Lease`** is `Send`. Dropping it, on any thread, requeues
  the buffer on the loop's thread. PipeWire can remove a buffer at any time, on
  renegotiation or disconnect, so a lease holds duplicated descriptors and a copy of
  the layout, never a pointer to mapped memory. A lease that outlives its buffer,
  stream, or loop requeues nothing. Model the states (dequeued, leased, removed,
  requeued, stream gone) with klaw against the code, and run Miri over the crate's
  mock.
- **`Buffer`** gains `metadata` and `crop`, which only the raw SPA buffer has today,
  and `Data::fd` returns a `BorrowedFd` for the kinds that carry one.
- **The dequeue check survives `mem::forget`.** A forgotten `Buffer` leaves the
  thread's flag set, so no later callback can dequeue. Restore it after each callback.
- **`PodBuf`** owns aligned bytes. `Pod::from_bytes` needs 8-byte alignment, but the
  serializer returns a `Vec<u8>`, so whether parsing works is up to the allocator.

Test against a headless PipeWire daemon with shared memory and DMA-BUF, including
renegotiation with leases out. This breaks the public API, so it lands with a `!`
title.

## Hosts

- linux

## Related

- [Loop](/quest/m1/kodecs-pipewire/loop.md) - which thread requeues a lease
