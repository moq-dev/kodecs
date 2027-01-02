# AAC checks

Run from the workspace root in the Nix development shell. The harness is
internal. The packaged crate has no dependencies.

```sh
just test kodecs-aac kodecs-aac-harness
bash kodecs-aac-harness/parity.sh
nix develop .#interop --command bash kodecs-aac-harness/vectors.sh
nix develop .#interop --command bash kodecs-aac-harness/he.sh
bash kodecs-aac-harness/bench.sh
swole sim --report .tmp/alloc.json -- -p kodecs-aac-harness --bench decode
swole bench -- -p kodecs-aac-harness --bench encode
```

The parity example compiles the Rattle case drivers as Rust and checks their
answers against the recorded interpreter results, including PCM and overlap.
It runs the baseline and AVX2 paths on capable x86-64 hosts and NEON on
AArch64. The script also runs scalar and SIMD WebAssembly with Node.
For ASan, use the nightly shell on Linux.

```sh
nix develop .#nightly --command env RUSTFLAGS=-Zsanitizer=address cargo test \
    -p kodecs-aac-harness --example parity --target x86_64-unknown-linux-gnu
```

`tests/encode.rs` encodes every layout at every rate, sweeps the bitrate, and
holds the size of each access unit and the sum of all to their limits.
Synthetic music, speech and castanets (`src/fixtures.rs`) have bounds on their
SNR, log spectral distance and noise-to-mask ratio, which works much like
that of PEAQ (`src/quality.rs`). A change that improves them should raise the
bounds. `data/speech.aac` has bounds on the SNR of its first loud frames
too, as they come before the encoder has saved any bits.

`vectors.sh` needs FFmpeg 9.0. It first has FFmpeg decode those streams, which
must match `kodecs-aac` at the full-accuracy limits, and compares the quality
with that of FFmpeg's encoder. Where FFmpeg spends less than its bitrate,
`kodecs-aac` gets only what it spent. They travel as LOAS (`src/loas.rs`), as ADTS
can't signal 7.1 with side speakers.

It then downloads hash-pinned ISO/IEC 14496-26 vectors and
reference PCM from the FATE suite. It checks each in-scope stream against
FFmpeg at the full-accuracy limits and checks the peak error against the
quantized 16-bit references. It also compares every channel to direct
`f64` synthesis from the reconstructed spectral lines. The standard leaves the
random sequence of PNS open, so two correct decoders differ in every sample
that has noise in it. For `al18_44`, which is all noise, and `data/speech.aac`,
which has some, the forward MDCT takes the references back to spectral lines.
The level of each band with noise must meet the same limits, and so must each
line of the others. Two seeds tell them apart. The PCE of `al07_96` declares
a coupling channel and must be rejected. The script also generates 96 kHz
5.1 and 7.1 streams with different test tones on each channel.

## HE-AAC conformance and timing

Run the following command from the workspace root.

```sh
nix develop .#interop --command bash kodecs-aac-harness/he.sh
```

It checks hash-pinned ISO/IEC 14496-26 SBR and PS streams on native Rust and
`wasm32-unknown-unknown +simd128` in Node. The harness compares raw access
units to FFmpeg 9.0 float PCM and the quantized ISO references. The 5.1
stream checks channel order with a program configuration element. The
dual-rate streams must also match ADTS output exactly. The stereo cases
check hierarchical, one-bit-short and sync-extension signalling, plus
implicit signalling when the core runs at or below 24 kHz. Single-rate
SBR with a 48 kHz core needs an explicit configuration.

The Swole decode benchmark uses synthetic 48 kHz stereo access units.
`he_decode` measures a complete block, with 0 denoting an SBR channel pair
and 20 or 34 denoting PS resolution. `envelope_and_hf` parses the payload
and runs QMF analysis and high-band reconstruction for one core channel.
`ps_filters` copies the input QMF matrix and applies the hybrid filters,
decorrelator and mixing. Both stage measurements exclude final synthesis.

`bench.sh` includes native and WebAssembly timings and reports stripped
module sizes. Each WebAssembly measurement includes Node startup and module
instantiation once per batch. A batch runs 1024 iterations of the native
LC or HE decode case, or 32 iterations of the 48-frame encode case at
1, 2 or 6 channels. The modules include the same fixtures as native.
Use `swole sim` on x86-64 Linux for native allocation counts.

To regenerate the small stereo fixture used by replay and allocation tests,
run the following command with FFmpeg 9.0.3.

```sh
ffmpeg -f lavfi -i 'aevalsrc=0.1*sin(2*PI*723*t)|0.2*sin(2*PI*1904*t):s=44100:d=0.08' \
    -c:a aac -aac_pns 0 -f adts kodecs-aac/tests/data/tones.aac
```

## Streams with ADTS checksums

`kodecs-aac/tests/data/crc.aac`, `crc-grouped.aac` and `crc-he-v2.aac` are the
first 4, 2 and 4 frames that FDK AAC 2.0.3 writes with `AACENC_TRANSMUX` 2 and
`AACENC_PROTECTION` 1. The library serves as a binary oracle for what ISO/IEC
14496-3 has the checksums cover. The input is a tone of 400 Hz on the left and
one of 700 Hz on the right with bursts of white noise.

| File | Object type | Rate | Bitrate | `AACENC_TPSUBFRAMES` |
| --- | --- | --- | --- | --- |
| `crc.aac` | 2 | 44.1 kHz | 128 kbit/s | 1 |
| `crc-grouped.aac` | 2 | 44.1 kHz | 128 kbit/s | 4 |
| `crc-he-v2.aac` | 29 | 48 kHz | 32 kbit/s | 2 |

## Streams from moq-audio

Both come from [moq-audio](https://github.com/moq-dev/moq/tree/main/rs/moq-audio/src/decode/test_data),
which has the source of the recording and the commands.

- `data/speech.aac` is 0.4 seconds of Neil Armstrong's Apollo 11 recording of
  July 20, 1969, in 44.1 kHz mono at 64 kbit/s by FFmpeg's encoder, with PNS.
  The recording is in the public domain in the United States. Credit: NASA /
  Neil Armstrong.
- `kodecs-aac/tests/data/he-v2.aac` is a tone of 400 Hz on the left and one of
  1000 Hz on the right, in 48 kHz HE-AAC v2 at 32 kbit/s by FDK AAC.
