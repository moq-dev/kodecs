# [M] Move kodecs-opus's large internal buffers to heap-initialized storage

## Goal

Move `kodecs-opus`'s large internal arrays to heap-initialized storage so
`Encoder::new` and `Decoder::new` stay comfortably within 512 KiB debug stacks
(including returning through `Result` and async call frames) without adding
per-packet allocations, breaking `#![deny(unsafe_code)]`, or regressing
`swole` throughput.

Non-goals: changing the public `Encoder` or `Decoder` API signatures, relaxing
`#![deny(unsafe_code)]`, or adding per-frame heap allocations.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#340](https://github.com/moq-dev/kodecs/issues/340)): ✅ move large internal
arrays in `kodecs-opus` to heap-initialized buffers. Downstream context:
[moq-dev/moq#10944](https://github.com/moq-dev/moq/issues/10944) and
[moq-dev/moq#11730](https://github.com/moq-dev/moq/pull/11730) hit 512 KiB
debug stack overflows on Swift cooperative workers and Linux arm64 in
`safe::encoder::Encoder::new` and `safe::celt::decoder::Decoder::new` via
`Stream::new` / `multistream::Decoder::new` (~196 KiB in those two decoder
frames alone).

- **Measure debug stack frames first (at `opt-level = 0`)**:
  - Note that the workspace root `Cargo.toml` sets
    `[profile.dev.package] kodecs-opus.opt-level = 1`, which optimizes away much
    of the large-array stack staging that hits downstream debug builds at
    `opt-level = 0`. Measure `std::mem::size_of` and unoptimized debug stack
    frame sizes (`--config 'profile.dev.package.kodecs-opus.opt-level=0'`) for
    `Encoder::new`, `Decoder::new`, `Stream::new`, `celt::Decoder::new`,
    `celt::Encoder::new`, `silk::Decoder::new`, `silk::Encoder::new`,
    `Tonality::new`, and `State::new`, and verify a 512 KiB worker-thread test
    fails under `opt-level = 0` before the fix.
- **Heap-initialize large arrays without `unsafe`**:
  - `kodecs-opus` enforces `#![deny(unsafe_code)]` (`kodecs-opus/src/lib.rs`).
    Naive `Box::new(Inner::new())` still stages large arrays on the debug stack
    before copying to the heap.
  - Allocate large fixed-size arrays directly on the heap via safe constructors
    (for example `vec![val; N].into_boxed_slice().try_into()` into `Box<[T; N]>`
    or `Box<[T]>` / `Vec<T>`, using `try_reserve_exact` where `Error::AllocFail`
    applies), targeting the largest inline arrays:
    - Decoder path: `celt::Decoder` (`decode_mem`, `mdct_scratch`, `spectrum`,
      `freq` in `kodecs-opus/src/safe/celt/decoder.rs`), `silk::Decoder`
      (`Channel`'s `exc_q14` and `out_buf` in `kodecs-opus/src/safe/silk/channel.rs`),
      and `Stream` / `multistream::Decoder` (`kodecs-opus/src/safe/decoder.rs`,
      `kodecs-opus/src/safe/multistream.rs`).
    - Encoder path: `encoder::analysis::Tonality` (`info: [Info; 100]`, `angle`,
      `d_angle`, `d2_angle`, `inmem` in `kodecs-opus/src/safe/encoder/analysis.rs`),
      `silk::Encoder` (`channels: [Channel; 2]` with `x_buf`, `nsq::State`,
      `pulses_lbrr` in `kodecs-opus/src/safe/silk/encoder/mod.rs` and `nsq.rs`),
      `celt::Encoder` (`prefilter_mem` in `kodecs-opus/src/safe/celt/encoder/mod.rs`),
      and `encoder::State` (`delay_buffer` in `kodecs-opus/src/safe/encoder/mod.rs`).
  - Also audit large stack locals in `Encoder::new`, `Decoder::new`, and hot
    encode/decode helpers so constructing and running a frame on a 512 KiB debug
    stack has ample margin.
- **Verify zero-alloc packet processing, stack headroom, and throughput**:
  - Keep `#![deny(unsafe_code)]` intact and verify `kodecs-opus/tests/alloc.rs`
    still passes with zero allocations during packet decode (and no per-packet
    allocations on encode).
  - Add a regression test spawning a 512 KiB worker thread
    (`std::thread::Builder::new().stack_size(512 * 1024)`) that constructs
    mono/stereo `Encoder` and mono/stereo/multistream `Decoder` through a
    `Result`-returning caller and processes a frame. Verify it fails before the
    fix and passes after the fix when `kodecs-opus` is compiled unoptimized
    (`cargo test -p kodecs-opus --config 'profile.dev.package.kodecs-opus.opt-level=0'`),
    and also keep a direct `std::mem::size_of::<Encoder>()` /
    `size_of::<Decoder>()` (or internal `Stream`) size bound assertion so even
    default `opt-level = 1` CI catches regressions if a large array is inlined
    again.
  - Benchmark whole-codec encode and decode throughput before and after with
    `just bench main -- -p kodecs-opus-harness` (the `opus` bench in
    `kodecs-opus-harness/benches/opus.rs`, not `kodecs-opus/benches/kernels.rs`
    which benchmarks isolated kernels without `Encoder`/`Decoder` state) to
    confirm no `swole` throughput regression from the extra indirection.
  - Run `nix develop --command just ci`.

## Closes

- [#340](https://github.com/moq-dev/kodecs/issues/340)

## Related

- [Add 16-bit PCM Decoder::decode and Encoder::encode to kodecs-opus](/quest/m2/kodecs-opus-i16-api.md) - adds lazy `i16` conversion scratch buffer on `Encoder`
