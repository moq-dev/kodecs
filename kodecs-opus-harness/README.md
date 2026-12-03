# kodecs-opus-harness

Checks Opus implementations against C libopus, bit for bit. This harness is unpublished.

Every implementation sits behind one `Decode` and `Encode` trait pair: kodecs-opus, C libopus
1.3.1 and C libopus 1.6.1, and for the benchmarks, C libopus 1.5.2 and 1.6.1 with SIMD.
[CANDIDATES.md](CANDIDATES.md) records the comparison that led to
the safe Rust port.

## What it checks

`just test` runs:

- `tests/decode.rs`: kodecs-opus decodes the streams moq-audio's encoder produces (SILK,
  hybrid, CELT; mono, stereo, 5.1; DTX; 10, 20, 40, and 60 ms) exactly as C libopus 1.3.1 does,
  clean, through isolated, burst, and long losses, across a reset, and with an output gain.
- `tests/encode.rs`: kodecs-opus encodes moq-audio's settings into the same packets as C
  libopus 1.3.1.
- `tests/vectors.rs`: kodecs-opus passes RFC 8251's test vectors under `opus_compare`, mono and
  stereo, and decodes them exactly as C libopus 1.3.1 does.
- `libopus::packet_tests`: the staged safe parser matches libopus 1.6.1 on packet framing
  and TOC metadata.
- `tests/celt.rs`: the staged safe CELT decoder decodes the CELT-only streams, vectors, and
  random CELT packets exactly as C libopus 1.6.1 does, at every output rate and channel count.
- `tests/silk.rs`: the staged safe SILK decoder decodes SILK-only streams, RFC 8251's SILK
  vectors, and random SILK packets, clean and lost, exactly as C libopus 1.6.1 does.
- `fuzz::tests`: the committed fuzz regressions and seeds decode alike in both.
- `tests/shipped.rs`: the SIMD builds decode every stream within rounding of scalar 1.6.1, so
  the benchmarks never time a miscompiled library.

The streams are generated speech and music (`src/stream.rs`), encoded by C libopus 1.3.1, so
the tests need no recorded audio.

## The rest

```bash
cargo run --release -p kodecs-opus-harness --example report  # every implementation against its C release
cargo bench -p kodecs-opus-harness --bench opus              # swole benchmarks, decode and encode
just fuzz opus_decode                                        # kodecs-opus's decoder against C 1.3.1
```

The benchmarks are swole `#[bench]` targets, one case per implementation and stream, each a
whole stream per call; `swole sim` counts their instructions. `kodecs-opus-safe` cases time the
staged safe decoder, a port of 1.6.1, on the CELT-only and SILK-only streams it decodes, against
`libopus-1.6.1` on the same streams. `libopus-<version>-simd` cases time libopus as it ships, the
bar for being faster than libopus in practice, and 1.5.2 beside 1.6.1 shows what 1.6 changed.

## C libopus

`build.rs` builds C libopus 1.3.1 and 1.6.1, and 1.3.1's `opus_compare`, from the official
tarballs with the `cc` crate, the same way on every OS: without SIMD or runtime CPU detection,
as kodecs-opus's c2rust input was, and without floating-point contraction, which Rust never
does. It builds 1.5.2 and 1.6.1 a second time as `./configure` does by default, with SIMD
intrinsics (x86-64's SSE4.1 and AVX2 chosen at runtime, AArch64's NEON) and the compiler's own
contraction. The harness loads each shared library at runtime, so every build shares one process.

The tarballs and RFC 8251's vectors are pinned by SHA-256 in [`/inputs.txt`](../inputs.txt).
`just fetch`, which `just check`, `just test`, and `just fuzz` run first, unpacks them into
`${XDG_CACHE_HOME:-~/.cache}/kodecs`; run it before a bare `cargo` command. Without them the
build or the tests fail.
