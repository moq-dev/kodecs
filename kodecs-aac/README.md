# kodecs-aac

AAC-LC, HE-AAC v1 and HE-AAC v2 decoding and AAC-LC encoding for native Rust and
`wasm32-unknown-unknown`, including `+simd128`. The decoder accepts MPEG-4 raw access
units or complete MPEG-2 and MPEG-4 ADTS frames. It recognizes `mp4a.40.2`,
`mp4a.40.02`, `mp4a.67`, `mp4a.40.5`, `mp4a.40.05` and `mp4a.40.29`.

## Getting started

From a Git checkout, run these commands in the workspace development shell.
The example encodes a short tone, hands its AudioSpecificConfig to the decoder,
and flushes the last frame with silence.

```sh
just rattle-check
cargo run -p kodecs-aac --example roundtrip
```

## Decoding

For raw AAC, pass the complete AudioSpecificConfig (ASC) from the container to
`Decoder::new`, then one access unit per call. The output rate, channel count
and samples per block are fixed at construction. Size buffers from
`decoder.config()` and `decoder.frame_len()` before submitting any audio.
`parse_config` reports the same format without opening a decoder.

```rust
use kodecs_aac::Decoder;

fn play(asc: &[u8], access_units: &[&[u8]]) -> Result<(), kodecs_aac::Error> {
    let mut decoder = Decoder::new(asc)?;
    let config = decoder.config();
    let channels = usize::from(config.channels);
    let mut pcm = vec![0.0; decoder.frame_len() * channels];
    for unit in access_units {
        let written = decoder.decode_interleaved(unit, &mut pcm)?;
        let audio = &pcm[..written * channels];
        // Play audio at config.rate Hz.
        assert_eq!(audio.len(), pcm.len());
    }
    Ok(())
}
# play(&[0x12, 0x08], &[&[0, 0, 0, 7]])?;
# Ok::<(), kodecs_aac::Error>(())
```

For ADTS, inspect the first frame with `AdtsConfig::parse` and construct
`AdtsDecoder` from the result. Probing reads only the configuration. Decode
every frame, starting with the first. `parse_adts` reads the frame length
from a stream prefix. `AdtsDecoder::packet_len` counts samples per channel
across all one to four blocks in the frame.

```rust
use kodecs_aac::{AdtsConfig, AdtsDecoder, Error};

fn play_adts(frames: &[&[u8]]) -> Result<(), Error> {
    let first = frames.first().ok_or(Error::Truncated)?;
    let probe = AdtsConfig::parse(first)?;
    let channels = usize::from(probe.config().channels);
    let mut decoder = AdtsDecoder::new(probe);
    let mut pcm = Vec::new();
    for frame in frames {
        let samples = decoder.packet_len(frame)?;
        pcm.resize(samples * channels, 0.0);
        let written = decoder.decode_interleaved(frame, &mut pcm)?;
        assert_eq!(written, samples);
    }
    Ok(())
}
# play_adts(&[&[0xff, 0xf1, 0x50, 0x40, 1, 0x7f, 0xfc, 0, 0, 0, 7]])?;
# Ok::<(), Error>(())
```

`Header::channel_config` distinguishes a numbered `AdtsChannelConfig::Standard`
from `AdtsChannelConfig::Program`, which requires a leading program
configuration element (PCE) in the first frame. The decoder checks block
positions and verifies every checksum that a frame has: the 16-bit ones of
ADTS, over its header and parts of each block, and the 10-bit one of an SBR
payload. `AdtsConfig::parse` and `parse_adts` don't verify any. Damage can
also fail a frame before its checksum is compared, with whichever error it
causes first.

### Speaker order

Both decoders write unclipped `f32` PCM at unit full scale. For
`Layout::Standard`, the output follows WAVE speaker order. You can pass
it directly to the encoder for the same layout. **Remove any previous
MPEG-to-WAVE reordering** when migrating.

| ISO configuration | SpeakerLayout | WAVE output |
| --- | --- | --- |
| 1 | `Mono` | center |
| 2 | `Stereo` | left, right |
| 3 | `Surround30` | left, right, center |
| 4 | `Surround40` | left, right, center, back center |
| 5 | `Surround50` | left, right, center, left surround, right surround |
| 6 | `Surround51` | left, right, center, LFE, left surround, right surround |
| 7 | `Surround71Front` | left, right, center, LFE, left back, right back, left center, right center |
| 11 | `Surround61` | left, right, center, LFE, left back, right back, back center |
| 12 | `Surround71` | left, right, center, LFE, left back, right back, left side, right side |

Configuration 7 has eight channels. Its extra pair is in front, as in
FFmpeg with `-strict strict`. By default FFmpeg interprets 7 as ordinary
7.1. Configuration 12 explicitly signals ordinary 7.1.

For `Layout::Program(program)`, output follows the PCE declaration.
`program.channels()` lists the core channels grouped by position (front,
side, back, LFE) and matched by type and tag. `Channel::Single(position)`
identifies one channel. `Channel::Pair(position)` appears twice for a
pair, left then right. Parametric stereo can expand a mono core to left
and right. Use `config.channels` for the output count.

For planar output, pass one mutable slice per channel to `decode_planar`.
Both decode methods return samples per channel and allocate nothing during
decode. A rejected packet leaves the output and decoder history untouched.
After lost packets, pass the next intact one. Nothing needs a reset.
To seek, `reset` forgets the audio so far without allocating, so that none of
it overlaps with what comes next.

## Encoding

```rust
use kodecs_aac::{ChannelLayout, EncodeError, Encoder, SampleRate};

/// Interleaved samples to raw access units, and the `AudioSpecificConfig` for them.
fn encode(pcm: &[f32]) -> Result<([u8; 5], Vec<Vec<u8>>), EncodeError> {
    let mut encoder = Encoder::new(SampleRate::Hz48000, ChannelLayout::Stereo, 128_000)?;
    let mut buffer = vec![0; encoder.max_packet_len()];
    let mut units = Vec::new();
    let mut frame = [0.0; Encoder::FRAME_LEN * 2];
    // A last frame of silence brings out the end of the input.
    for samples in pcm.chunks(frame.len()).chain([&[][..]]) {
        frame.fill(0.0);
        frame[..samples.len()].copy_from_slice(samples);
        let written = encoder.encode_interleaved(&frame, &mut buffer)?;
        units.push(buffer[..written].to_vec());
    }
    Ok((encoder.config(), units))
}
# assert_eq!(encode(&[0.1; 5000])?.1.len(), 4);
# Ok::<(), EncodeError>(())
```

Use `SampleRate::try_from(hz)` for a rate in hertz. The encoder accepts the
twelve standard rates from 8 to 96 kHz. It takes `f32` samples interleaved
or in one slice per channel, in the WAVE order above. `ChannelLayout`
covers configurations 1 through 6 and 12. Its `Surround71` has side
speakers. ADTS cannot carry configuration 12.

`Encoder::bitrates(rate, layout)` returns the inclusive bitrate range.
A bitrate outside this range, a non-finite sample or one over 65536 times
full scale, or a slice of the wrong size returns an error and leaves the
stream as it was.

- A decoder gives `Encoder::PRIMING` samples, 1024 per channel, before the
  first one of the input. The encoder holds back nothing else.
- `set_bitrate` takes effect with the next frame, bandwidth included, and
  keeps the stream and its `AudioSpecificConfig`.
- The stream never spends more than its bitrate. Frames that need less leave
  up to one largest unit for later ones, and what they never need isn't
  filled up. No access unit is over 6144 bits for each channel but the LFE.
  A new stream builds these savings up over its first 24 frames.
- The `AudioSpecificConfig` says that there is no SBR. Decoders, this one
  included, may otherwise expect it at 24 kHz and below, and double the rate.

It uses long and short windows, mid/side stereo, a masking model and a bit
reservoir, but no TNS, noise substitution or intensity stereo. As it doesn't
look ahead, an attack early in a frame stays in a long window. The encoder then
lowers the noise there instead, which hides less of it than short windows do.

## WebAssembly

Build the library for a runtime with WebAssembly SIMD support. With a
standalone Rust toolchain, install the target with
`rustup target add wasm32-unknown-unknown` first.

```sh
RUSTFLAGS="-C target-feature=+simd128" cargo build --release -p kodecs-aac --target wasm32-unknown-unknown
```

Apply the same flags to the application linking the crate. Omit the SIMD flag
for engines without SIMD support. The Rust API and buffer sizes are the same
on both targets. The library provides no JavaScript bindings.

## Scope

The core supports 1024 samples per block, long and eight-short windows, and
one to eight channels. A different rate or layout needs a new decoder.
Coupling, prediction, 960-sample frames and other core object types are
unsupported.

HE-AAC v1 adds spectral band replication (SBR) to the LC core. HE-AAC v2
uses parametric stereo (PS) to reconstruct stereo from a mono core. The
decoder reads hierarchical and sync-extension signalling, including GPAC's
one-bit-short configuration. It fixes the output shape before decoding
the first packet.

- A core at 24 kHz or below with implicit SBR permission uses twice its
  rate and produces 2048 samples per channel per block, even on LC blocks.
  Explicit signalling can also select single-rate synthesis (1024 samples).
- When PS is signalled or implicitly permitted for a mono core, configuration
  1 in the table above yields left and right channels. The two are identical
  until a PS header arrives. Both 20- and 34-band PS support phase data.
  A hierarchical configuration of object type 5 (`mp4a.40.5`) counts as such,
  as ISO/IEC 14496-3 leaves PS open there and streams carry it in their frames.
- Rates without tables of their own, such as 7350 Hz or an explicit 24-bit
  rate, take those of the range they fall into, for SBR as for the core.
- A payload that contradicts the configured rate or layout returns
  `Error::Changed`. A rejected multi-block ADTS frame commits no partial
  overlap, SBR or PS history.
- SBR and PS data often count from the block before and leave out their
  headers. When they can't be read for that reason, as after lost packets, the
  block plays without its high band or its stereo image, until one arrives that
  stands alone. Data that has its header and is still wrong by itself is
  `Error::Invalid`, as is a bad ADTS or SBR checksum. A gap whose values stay in range
  can't be told from an intact stream, and may sound wrong until then.

## Verification

The native Rattle core has `#![total]` and `#![never_panics]` and contains no
unsafe code. The proof checks bounds, integer overflow and termination of
the Rattle MIR with 64-bit `core` and `alloc`. The AAC crate checks `usize`
bounds for both 32 and 64 bits. The generated mir2rs runtime uses checked
operations on 32-bit targets including WebAssembly and unchecked operations
on 64-bit targets. The proof does not cover the translation, rustc, Rust
shell, or audio accuracy. The handwritten shell forbids unsafe code.

`just rattle-package` checks an unpacked archive with the generated
Rust included, offline with plain Cargo and no snek. The workspace AAC
harness replays interpreter results and checks the transforms against
direct `f64` sums and full streams against ISO/IEC 14496-26 tolerances
and FFmpeg 9.0.

The encoder has the same MIR guarantees. The harness compares decoded PCM
for every supported encoder layout and rate with FFmpeg 9.0 at the ISO
full-accuracy tolerances. Tests also check packet sizes and measure
signal-to-noise ratio, log spectral distance and noise-to-mask ratio on
synthetic music, speech and attacks. These tests do not assess perceived
quality in a listening trial.

## Clean-room sources and licenses

The implementation follows ISO/IEC 14496-3. FFmpeg is a binary test oracle.
The intensity stereo polarity rule for an all-band mask agrees with libxaac.
No libxaac code or tables are included.

MIT AND BSD-3-Clause. `src/bits.rt` derives from BSD-3-Clause ChromiumOS
code (LICENSE-rbsp). The rest is MIT, adapted from the AAC bitstream and DSP programs in
[kixel-ai/rattle2](https://github.com/kixel-ai/rattle2/commit/1709c117fae31a8f712789c4afc199338a66ea87).
The spectral, scalefactor, window-band, QMF, SBR and PS tables use
ISO/IEC 14496-3 values via oxideav-aac 0.2.0 (MIT). LICENSE has both
copyright notices. The `books.py`, `tables.py` and `he_tables.py` scripts
reproduce the large lookup tables.

The native-Rattle codec modules are certified with `specs/Allows.antt` as `no_more` paths. Their MIR permits no heap allocation or system call. The thin Rust adapters remain covered by the crate tests.
