# [L] One kodecs-nvenc encode call

## Goal

`kodecs-nvenc` encodes a picture with one safe call that returns its bytes. A caller
sets plain options, not driver structs, and moq-video keeps no unsafe code for this
crate.

## Plan

```rust
let mut encoder = Encoder::open(&cuda, &encode::Config {
    codec, size, framerate, preset, rate, qp, gop, color,
})?;
let encoded = encoder.encode(&input, Force::Idr)?;   // { data, keyframe }
encoder.set_bitrate(bitrate)?;
```

Decided 2026-12-22 (maintainer, `/quest-plan`):

- ✅ One call (rejected: keeping `encode_picture` and `finish`). It gives up starting a
  second picture before the first is read, which nothing uses. Today that compiles
  even when finished out of order, and dropping a `Submission` blocks.
- ✅ `sys` stays public (rejected: hiding it), since other crates use the raw bindings.

Decided 2026-12-21 (maintainer): ✅ delete the held-picture path (rejected: keeping it
for lookahead and B pictures, which sessions already refuse).

- **`Config`** covers what moq-video sets through raw structs and four `unsafe` sites:
  codec and profile, a framerate fraction, preset, rate control with its buffer size,
  QP bounds, GOP length, and color. Picture-type decision and headers on every
  keyframe are always on, and B pictures and lookahead always off, instead of options
  that fail later.
- **Refusals name their reason.** A size below the driver's minimum says what the
  minimum is, using the query from [#442](https://github.com/moq-dev/kodecs/issues/442).
  moq-video waits on that issue sooner, so it gets its own fix on the current API
  first.
- **Opening never panics.** `Encoder::load` does not check `libcuda`, and `cudarc`
  panics without it, so moq-video probes for the library itself.
- **`cuda::Buffer`** is owned NV12 memory with its pitch, allocated and registered
  safely, which the [decoder](/quest/m2/kodecs-nvenc-decoder.md) also returns.
  Whichever quest lands first adds it. One
  `unsafe` constructor takes memory from elsewhere. Keep plain `cuMemAlloc` memory.
- Remove `HeldPicture`, `HeldInput`, `HeldMapping`, and the `hold` methods. The driver
  may still write to buffers after it asks for more input, so that answer keeps today's
  `abandon` behavior and ends the session with an error.
- Keep the session's buffer reuse and the retune that preserves the buffer's ratio to
  the bitrate.

Update the mock-driver tests, run Miri and `just nvidia`, and check that moq-video
produces the same bytes on it with an untracked patch. The old `Session` API goes in
the same `!` release. Write `MIGRATE.md`'s table.

## Hosts

- linux - `just nvidia` needs an NVIDIA GPU
