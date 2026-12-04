# Safe Opus candidates

**Historical report.** On 2026-12-01 the maintainer chose path (c), a safe Rust port of
libopus 1.6.1 staged in `kodecs-opus`. The [Opus safety epic](https://github.com/moq-dev/kodecs/blob/e81e5906ba5d2a2ea95a9c4dacc0e5def5679a8f/quest/m1/opus-safe/README.md)
records the decision and rollout. The results and commands below describe the
[original comparison](https://github.com/moq-dev/kodecs/pull/19).

[The opus-safe epic](https://github.com/moq-dev/kodecs/blob/e81e5906ba5d2a2ea95a9c4dacc0e5def5679a8f/quest/m1/opus-safe/README.md) makes `kodecs-opus` safe by one of four
paths. This compares them on what the maintainer picks from: correctness, CPU, binary size, and
the work to finish and maintain each. Measured 2026-12-01 on x86-64 Linux with this crate's
harness; [Reproducing](#reproducing) has the commands.

- **(a)** convert kodecs-opus, libopus 1.3.1 transpiled by c2rust, to safe Rust in place,
  module by module;
- **(b)** adopt [opus-pure](https://crates.io/crates/opus-pure) 0.2.6, a pure-Rust port of
  libopus 1.6.1;
- **(c)** port C libopus to idiomatic safe Rust from scratch;
- **(d)** write our own implementation from RFC 6716 and RFC 8251.

The bar, decided in the epic: codec logic under `#![forbid(unsafe_code)]`, and a decoder that
passes RFC 8251's vectors under `opus_compare` and matches, bit for bit, the C release it ports
on moq-audio's encoder streams, clean and through loss.

## Summary

| | (a) in place | (b) opus-pure | (c) clean port | (d) from the RFCs |
|---|---|---|---|---|
| Decoder bit-exact to its C release | yes, every stream, pattern, and vector | SILK only; hybrid and CELT differ at 128 to 137 dB, DTX and CELT concealment at 13 to 99 dB | by construction, once done | no: the RFC leaves the float DSP to the reference code |
| Encoder packets match its C release | all 14 settings | almost none | by construction, once done | not required, not expected |
| `unsafe` in codec logic | 456 `unsafe` keywords today, 0 when done | 164, SIMD intrinsics inline in 10 codec modules | 0 | 0 |
| Decode CPU against scalar C | +7% to +38% today | +15% to +26% (with SIMD) | unknown, likely near (a) | unknown |
| Encode CPU against scalar C | -2% to +5% today | -32% to -4% (with SIMD) | unknown | unknown |
| Binary size, decode and encode | 564 KB (241 KB decode only) | 818 KB (374 KB decode only) | likely near (a) | unknown |
| Work to finish the decoder | 3 to 4 L quests, each landing on its own | none to adopt; meeting the bar needs upstream to undo its SIMD design | 1.5 to 2 times (a), landing all at once | more than (c) for the same bar |
| Maintenance | we own 38k lines shaped like libopus 1.3.1 | one outside maintainer, releasing often | we own a new codebase | we own a new codebase and its spec reading |

**Recommendation: (a).** It is the only candidate that meets the correctness bar today, so
every conversion step can be checked bit for bit against C 1.3.1 by the harness and the fuzz
target, and each lands on its own without a flag day. Both spike slices converted in minutes
and matched the transpiled code on their first run. (b) fails the bar in ways its own design
causes, (c) is (a)'s work redone with less to check against along the way, and (d) cannot meet
the bar without becoming (c).

## Correctness

`cargo run --release -p kodecs-opus-harness --example report` prints the full tables; this
summarizes them. Each candidate is held to the C release it ports: kodecs-opus to 1.3.1,
opus-pure to 1.6.1. The streams are the 15 `stream::SPECS`, C libopus 1.3.1's encodes of
moq-audio's settings (SILK, hybrid, and CELT; mono, stereo, and 5.1; DTX; 10, 20, 40, and 60 ms
frames, the 40 ms CELT packets holding two frames each), each decoded at 48 kHz clean, with
isolated losses, with bursts of 6, with a run of 10, and with a reset halfway.

| | kodecs-opus against 1.3.1 | opus-pure against 1.6.1 | libopus 1.6.1 against 1.3.1 |
|---|---|---|---|
| SILK streams, every pattern | exact | exact | exact clean, 35 to 64 dB through loss |
| SILK and hybrid with DTX | exact | 54 to 55 dB clean, 13 to 26 dB with isolated losses | 53 to 58 dB clean |
| Hybrid streams, clean | exact | 129 to 132 dB | 131 to 134 dB |
| Hybrid through loss | exact | 128 to 133 dB | 17 to 45 dB |
| CELT streams, clean | exact | 137 dB | 138 to 139 dB |
| CELT through loss | exact | 48 to 99 dB | 13 to 36 dB |
| 5.1 surround through loss | exact | fails: `InvalidPacket` on every lost packet | 19 to 24 dB |
| RFC 8251 vectors, `opus_compare` | all pass, 96.2% to 100% | all pass, 96.2% to 100% | all pass |
| RFC 8251 vectors, against the C decode | exact | exact on 02 to 04 only | differs on 9 of 12 |
| Encoded packets | 2,491 of 2,491 identical | at most 1 a stream, besides DTX frames | 0% to 38% identical |

The last column is for scale: libopus changed its float output between 1.3.1 and 1.6.1, so
bit-exactness only holds against the release a candidate ports. Each vector's `opus_compare`
quality is the better of its two references, as `run_vectors.sh` passes on either; the vector
check covers PCM only, not the final range the `.bit` files also carry.

opus-pure's own README says its CELT and hybrid decode reorder floating-point sums for its SIMD
kernels, and calls bit-exact CELT concealment impossible. kodecs-opus shows it is possible when
the arithmetic follows libopus's order, but making opus-pure do that means reworking the
kernels its speed comes from. Its multistream decoder refusing every lost packet is a bug that
would turn each surround loss into an error in moq-audio. It also offers no DTX state readback,
which moq-audio's encoder reads (`in_dtx`).

The harness found one deviation in kodecs-opus: its `float2int` rounded ties up, as the
patched C reference unsafe-libopus validated against did, where libopus rounds ties to even.
SILK and hybrid encodes diverged from stock libopus 1.3.1 within a few frames. This PR fixes it
(`celt/float_cast.rs`), so kodecs-opus's encoder now matches C 1.3.1 packet for packet; decoding
was never affected.

Fuzzing kodecs-opus's decoder against C 1.3.1 (`fuzz/`) ran about 35,000 executions over nine
minutes without a difference.

## CPU

`swole sim` counts instructions under Valgrind, in thousands per millisecond of audio. C
libopus here has no SIMD, like kodecs-opus; opus-pure picks its SIMD kernels at runtime, so
against a SIMD build of C it would fare worse than shown.

| | C 1.3.1 | kodecs-opus | C 1.6.1 | opus-pure |
|---|---|---|---|---|
| Decode SILK WB mono | 9.3 | 12.9 (+38%) | 9.1 | 10.6 (+16%) |
| Decode hybrid FB mono | 15.4 | 19.2 (+25%) | 15.5 | 19.5 (+26%) |
| Decode CELT FB stereo | 23.8 | 26.6 (+12%) | 23.9 | 28.9 (+21%) |
| Decode 5.1 surround | 68.2 | 72.7 (+7%) | 68.4 | 78.9 (+15%) |
| Encode SILK WB mono | 101.9 | 99.4 (-2%) | 106.6 | 95.2 (-11%) |
| Encode hybrid FB mono | 117.1 | 118.8 (+1%) | 123.1 | 118.0 (-4%) |
| Encode CELT FB stereo | 85.8 | 89.7 (+5%) | 93.4 | 63.8 (-32%) |

Even at its worst, every candidate decodes a 20 ms frame of 5.1 in under a millisecond of a
core. kodecs-opus's SILK decode overhead is likely the heap allocations c2rust made of C's
variable-length stack arrays (`silk_decode_core` allocates four `Vec`s a call), which path (a)
removes as it converts; bounds checks add back some of what that saves.

## Binary size

A release binary that creates an encoder and a decoder and codes one frame, stripped, less the
same program without Opus (351 KB):

| | encode and decode | decode only |
|---|---|---|
| kodecs-opus | 564 KB | 241 KB |
| opus-pure | 818 KB | 374 KB |
| C libopus 1.3.1, whole `.so` text | 391 KB | |
| C libopus 1.6.1, whole `.so` text | 431 KB | |

## Work to finish

The decoder path in kodecs-opus is 16,585 lines in 76 files, 13,643 of them in files that still
use `unsafe` (181 sites); the range coder and the tables are already safe. The encoder adds
21,898 lines. The C decoder path it came from is 15,383 lines.

Each spike is in `kodecs-opus/src/spike/`, test-only, and checked bit for bit against the
transpiled code by `cargo test -p kodecs-opus spike`:

- **(a) and (c): CELT's PVQ decode** (`pvq.rs`), `alg_unquant` and the codebook behind it,
  about 230 transpiled lines rewritten as 150 lines of safe Rust over slices. Five minutes of
  agent time, reading the C beside the transpiled code; it matched on 20,000 random codewords on
  its first run.
- **(d): the range decoder and the start of a CELT frame** (`range.rs`, `celt_frame.rs`), RFC
  6716 §4.1 and §4.3's silence, post-filter, transient, and intra flags and coarse energy,
  written from the RFC's text. Six minutes; it matched the transpiled decoder's symbols, bit
  counts, and band energies on 2,000 random byte strings and over 500 real CELT frames on its
  first run.

Leaf code like this converts fast because the harness says at once whether it is right. The
slices extrapolate to a few hours of conversion for the whole decoder, but they understate the
rest: the decoder state is one allocation with SILK and CELT states at byte offsets and CELT's
buffers trailing its struct; concealment, comfort noise, the resampler, and stereo and mode
transitions run only on paths the loss patterns reach; and the transpiled code aliases
pointers across modules ([moq-dev/kodecs#20](https://github.com/moq-dev/kodecs/pull/20) fixes
the decoder's). By path:

- **(a)** splits into 3 or 4 L quests that each land with the harness green: CELT's DSP leaves,
  the CELT decoder and its concealment, the SILK decoder with concealment and comfort noise, and
  the Opus and multistream layers with an owned state layout. The encoder is another 4 or 5.
  Every step is incremental, and the moq-audio API never changes.
- **(b)** needs no conversion, but nothing in it can be checked against the bar until upstream
  agrees to match libopus's arithmetic order and move its intrinsics out of the codec modules;
  posting there needs the maintainer's OK. Relaxing the bar to conformance would instead accept
  the loss differences above.
- **(c)** converts the same lines from C into new types, so it cannot sit behind kodecs-opus's
  internal interfaces as (a) does; it lands whole, checked only at the end. Estimate 1.5 to 2
  times (a)'s decoder work, with the risk concentrated in the last step.
- **(d)** gets the bitstream exactly right from the RFC, as the spike shows: the range coder,
  Laplace and PVQ codebooks, and bit allocation are specified to the bit. The float DSP is not:
  RFC 6716's normative decoder is the C reference code, and the MDCT, post-filter, concealment,
  and resampler are specified only as that code, so matching C bit for bit means transcribing
  it, which is (c) with extra steps. Written independently, it could meet only the conformance
  bar the epic rejected.

## Maintenance

- **(a)** leaves us owning 38k lines shaped like libopus 1.3.1, with no upstream: unsafe-libopus
  has dropped the multistream API and not released since 2024-11. libopus fixes after 1.3.1 are
  ported by hand, and the harness keeps every change bit-exact with C 1.3.1.
- **(b)** depends on one outside maintainer who releases often (0.2.5 to 0.2.6 during this
  comparison); each bump needs review against the harness, and any fix we need goes through
  upstream.
- **(c)** and **(d)** leave us owning a new codebase; (d) also owns every judgment the RFC left
  to the reference code.

## Reproducing

Use the [original candidate checkout](https://github.com/moq-dev/kodecs/commit/d08c238243ce34ef931011f5c5f64b2d555bc913).
Inside `nix develop`, which builds C libopus 1.3.1 and 1.6.1 without SIMD and fetches RFC
8251's vectors:

```bash
cargo run --release -p kodecs-opus-harness --example report  # correctness tables
swole sim -- -p kodecs-opus-harness --bench opus             # instruction counts (needs valgrind)
cargo test -p kodecs-opus spike                              # the spikes against the transpiled code
just fuzz opus_decode -- -max_total_time=300                 # the decoder against C 1.3.1
```

Binary sizes came from a scratch crate of three `main`s built with `--release` and
`strip = true`, as described above, and `size` on each C library.
