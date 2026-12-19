# [M] Move kodecs-opus's large internal buffers to heap-initialized storage

## Goal

Resolve the small encode-time increase measured in [#369](https://github.com/moq-dev/kodecs/pull/369).
Keep the existing public API, safe Rust, zero per-packet allocations and the
512 KiB unoptimized worker stack guarantee.

## Plan

The encoder and decoder now allocate large buffers during construction. The
worker, inline-size and allocation tests cover those changes. On x86-64 Linux,
paired timings of the Rust whole-codec harness showed a small increase in
encoding time. Grouping the analysis buffers did not resolve it. Reusing PCM
scratch reduced the debug frame size, but a timing difference remained.

- Run `just bench main -- -p kodecs-opus-harness` on an idle host against the
  pre-change baseline (`404d7b01` if the stack fix is already on main). Compare
  whole-codec encode and decode with identical compiler settings and inputs.
- If the difference repeats, profile the affected encoder cases and address
  the measured hot paths. Preserve the allocation and stack bounds.
- Verify the unoptimized worker with
  `cargo test -p kodecs-opus --config 'profile.dev.package.kodecs-opus.opt-level=0'`
  and run `nix develop --command just ci`.

## Closes

- [#340](https://github.com/moq-dev/kodecs/issues/340)

## Related

- [Add 16-bit PCM Decoder::decode and Encoder::encode to kodecs-opus](/quest/m2/kodecs-opus-i16-api.md) - adds lazy `i16` conversion scratch buffer on `Encoder`
