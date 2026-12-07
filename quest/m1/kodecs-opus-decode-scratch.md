# [S] Stop kodecs-opus decode zeroing and allocating per packet

## Goal

`kodecs-opus` decoding makes no heap allocation per packet and stops zeroing a
maximum-size MDCT scratch buffer on every inverse transform, while staying
bit-exact with libopus 1.6.1.

## Plan

Evidence from `swole sim` on the `opus` bench at `afba871`
([#208](https://github.com/moq-dev/kodecs/issues/208)):

- `celt::mdct::backward` (`kodecs-opus/src/safe/celt/mdct.rs`) declares
  `let mut scratch = [Cpx::default(); MAX_N / 4]` per call, zeroing 3,840 bytes
  even for short blocks: about 9% of `surround-5.1` and `hybrid-fb` decode
  cycles, and 56% of the 5.1 gap to `libopus-1.6.1-simd`.
- `multistream::Decoder::decode_float` (`kodecs-opus/src/safe/multistream.rs`)
  builds a fresh `Vec<Packet>` per packet (150 allocations where libopus makes 0).

Give the CELT decoder a scratch buffer it owns and pass `&mut [Cpx]` into
`backward`, so nothing is zeroed per call (no `unsafe`/`MaybeUninit`). Have
multistream parse its elementary packets as byte ranges into a buffer the
`Decoder` keeps beside `self.scratch`. Size both, and the PCM `self.scratch`
that grows lazily today, for the largest packet when the `Decoder` is built,
so the first packet and a larger one after a smaller one allocate nothing
either. Check `safe/decoder.rs`'s per-call `[0.0; MAX_10_MS_STEREO]` for the
same zeroing cost. Confirm with `swole sim` against the base on the `opus`
bench (cycles down, allocations 0), plus a test that counts allocations on a
first decode and on a larger packet after a smaller one;
`kodecs-opus-harness` checks bit-exactness.

## Closes

- [#208](https://github.com/moq-dev/kodecs/issues/208)
