# kodecs

Rust codecs, media protocols and device APIs. Each crate works independently of [MoQ](https://github.com/moq-dev/moq).
See them run at [kodecs.kixel.me](https://kodecs.kixel.me).

- **H.264** — clean-room Rust under MIT or Apache-2.0, with the included `rbsp` implementation under BSD-3-Clause. Decode as fragments of a NAL unit arrive, down to the last complete macroblock. Its cores, from the bits to the reconstructed samples, are native Rattle, which proves that no input panics, loops forever, or reads out of bounds. The decoder matches [99/99 in-scope ITU-T H.264.1 streams](kodecs-h264-harness/tests/conformance.rs) bit for bit. In the same harness, OpenH264 [fails 43 streams](kodecs-h264-reference/tests/conformance.rs) and differs from FFmpeg on [9 of 10 High-profile 1080p captures](kodecs-h264-reference/tests/clips.rs).
- **H.265** — a clean-room software decoder for progressive 8-bit 4:2:0 Main-profile streams up to level 6.2, with `kodecs-h265`'s opt-in `decode` feature. Its cores are native Rattle too. It decodes [every Main-profile ITU-T H.265.1 version 1 stream](kodecs-h264-reference/tests/h265_decode.rs), 136 of them, to the ITU's MD5. FFmpeg differs from it on 2. Other profiles are refused with a typed error.
- **Opus** — a port of scalar libopus 1.6.1, all of it in Rattle, which proves that no input panics or reads out of bounds. Only the [private translation](kodecs-opus/README.md#verification-and-scope) uses `unsafe`. The decoder matches it bit for bit on [12/12 RFC 8251 vectors](kodecs-opus-harness/tests/vectors.rs).
- **Linux hardware** — build without system development headers. ALSA, PipeWire, VA-API and NVIDIA libraries load at runtime with `dlopen`. V4L2 uses kernel ioctls directly.

There is no software decoder here for AV1 (including dav1d) or VP9.
See [llms.txt](llms.txt) for API conventions and tested entry points.

## Try the codecs

In your own project, run `cargo add kodecs-h264` for video or `cargo add kodecs-opus` for audio.
Both build with Rust alone from crates.io. A checkout of this repository also needs `snek` and Python, which the Nix
dev shell has, to translate the Rattle sources. The workspace examples generate their own inputs.

```sh
nix develop --command cargo run -p kodecs-h264 --example roundtrip
nix develop --command cargo run -p kodecs-opus --example roundtrip
```

The [H.264 example](kodecs-h264/examples/roundtrip.rs) compares decoded I420 with the encoder's reconstruction.
The [Opus example](kodecs-opus/examples/roundtrip.rs) conceals two lost stereo packets and trims codec delay.

<details>
<summary>Encode and decode a single gray I420 picture</summary>

Encode and decode a single gray I420 picture with [kodecs-h264](kodecs-h264/README.md#quick-start).

```rust
use kodecs_h264::{Decoder, Encoder, PlaneRef, Yuv420, encode::Config};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut encoder = Encoder::new(Config::new(16, 16, (30, 1)))?;
    let y = PlaneRef { data: &[128; 256], stride: 16, width: 16, height: 16 };
    let c = PlaneRef { data: &[128; 64], stride: 8, width: 8, height: 8 };
    let mut out = Vec::new();
    let encoded = encoder.encode(Yuv420 { y, cb: c, cr: c }, false, &mut out)?;
    assert!(encoded.keyframe);

    let mut decoder = Decoder::new();
    let unit = decoder.decode_access_unit(&out, 0)?;
    assert_eq!(unit.lost, None);
    let picture = decoder.next_picture().unwrap();
    assert_eq!((picture.width(), picture.height()), (16, 16));
    Ok(())
}
```

</details>

<details>
<summary>Encode and decode 20 ms of stereo audio</summary>

Encode and decode 20 ms of stereo audio with [kodecs-opus](kodecs-opus/README.md#quick-start).

```rust
use kodecs_opus::{Application, Channels, Decoder, Encoder, Mapping, SampleRate};

fn main() -> Result<(), kodecs_opus::Error> {
    let mut encoder = Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio)?;
    let mut decoder = Decoder::new(SampleRate::Hz48000, &Mapping::stereo())?;
    let mut packet = [0; 4000];
    let len = encoder.encode(&[0; 960 * 2], &mut packet)?;
    let mut pcm = [0; 5760 * 2];
    let n = decoder.decode(&packet[..len], &mut pcm)?;
    assert_eq!(n, 960);
    let stereo = &pcm[..n * 2];
    assert_eq!(stereo.len(), 1920);
    Ok(())
}
```

</details>

## Crates

The tables describe the workspace. Releases on crates.io are versioned independently and may lag behind.

### Codecs

| Crate | Capability | Platform | Safety and verification | License |
| --- | --- | --- | --- | --- |
| [kodecs-aac](kodecs-aac) [↗](https://crates.io/crates/kodecs-aac "crates.io") | Separate raw and ADTS decoders for AAC-LC and HE-AAC v1/v2, AAC-LC encoding, WAVE order for numbered layouts | Rust, WebAssembly | Rattle MIR proofs, reference and conformance tests | MIT and BSD-3-Clause |
| [kodecs-aec](kodecs-aec) [↗](https://crates.io/crates/kodecs-aec "crates.io") | Cancel echo, suppress noise, level speech and limit peaks in 10 ms frames, 16 to 48 kHz | Rust, WebAssembly | Rattle MIR proofs, synthetic room tests, fuzz replay | BSD-3-Clause |
| [kodecs-h264](kodecs-h264) [↗](https://crates.io/crates/kodecs-h264 "crates.io") | Parse and write AVC, decode progressive 8-bit 4:2:0 through High, encode Constrained Baseline, Main and High | Rust, WebAssembly | Rattle MIR proofs, conformance, SIMD vs scalar tests | (MIT or Apache-2.0) and BSD-3-Clause |
| [kodecs-h265](kodecs-h265) [↗](https://crates.io/crates/kodecs-h265 "crates.io") | Parse HEVC parameter sets and slice headers, manage a generic proven DPB, and decode Main-profile video | Rust, WebAssembly | Rattle MIR proofs, ITU-T H.265.1 conformance, differential fuzzing against FFmpeg | BSD-3-Clause and MIT |
| [kodecs-opus](kodecs-opus) [↗](https://crates.io/crates/kodecs-opus "crates.io") | Encode mono/stereo, decode multistream, inspect packets | Rust, WebAssembly | Rattle MIR proofs, bit-exact libopus 1.6.1 comparisons | BSD-3-Clause |
| [kodecs-yuv](kodecs-yuv) [↗](https://crates.io/crates/kodecs-yuv "crates.io") | Convert 8-bit I420, NV12 and YUYV to and from RGB, and scale on the CPU | Rust, WebAssembly | Rattle MIR proofs, `f64` reference comparisons | MIT or Apache-2.0 |

### Containers and protocols

All container and protocol crates are sans-IO: callers own sockets, files, clocks and durability.

| Crate | Capability | Platform | Safety and verification | License |
| --- | --- | --- | --- | --- |
| [kodecs-flv](kodecs-flv) [↗](https://crates.io/crates/kodecs-flv "crates.io") | Read and write FLV files and typed audio, video and script bodies for Enhanced RTMP | Rust | Rattle MIR proofs, wire round trips, fuzz targets | MIT or Apache-2.0 |
| [kodecs-mp4](kodecs-mp4) [↗](https://crates.io/crates/kodecs-mp4 "crates.io") | Mux and read fMP4/CMAF with typed tracks and sample flags. Index, record or repair MP4 files | Rust, WebAssembly | Rattle MIR proofs, model tests, wire fixtures, fuzz targets | MIT or Apache-2.0 |
| [kodecs-mpegts](kodecs-mpegts) [↗](https://crates.io/crates/kodecs-mpegts "crates.io") | Demux, packetize, recover clocks and schedule transport streams | Rust | Rattle MIR proofs, property tests, fuzz replay | (MIT or Apache-2.0) and BSD-3-Clause |
| [kodecs-rtmp](kodecs-rtmp) [↗](https://crates.io/crates/kodecs-rtmp "crates.io") | Serve, dial, publish and play RTMP | Rust | Rattle MIR proofs, model tests, fuzz replay, FFmpeg interop | MIT |
| [kodecs-rtsp](kodecs-rtsp) [↗](https://crates.io/crates/kodecs-rtsp "crates.io") | RTSP 1.0 client, RTP depacketizers and RTCP sender reports | Rust, WebAssembly | Rattle MIR proofs, model tests, redacted errors, fuzz targets | (MIT or Apache-2.0) and BSD-3-Clause |
| [kodecs-srt](kodecs-srt) [↗](https://crates.io/crates/kodecs-srt "crates.io") | SRT live mode, handshakes, timed delivery and retransmission | Rust | Rattle MIR proofs, model tests, fuzz replay, libsrt interop | Apache-2.0 |
| [kodecs-webrtc](kodecs-webrtc) [↗](https://crates.io/crates/kodecs-webrtc "crates.io") | Sans-IO WHIP/WHEP sessions: ICE, DTLS-SRTP, RTP/RTCP, SDP, browser codec packetizers and a shared fanout ring | Rust, WebAssembly (all but DTLS) | Rattle MIR proofs, RFC vectors, model checks, fuzz targets, FFmpeg and str0m interop | MIT or Apache-2.0 |

### Platform devices

| Crate | Capability | Platform | Safety and verification | License |
| --- | --- | --- | --- | --- |
| [kodecs-alsa](kodecs-alsa) [↗](https://crates.io/crates/kodecs-alsa "crates.io") | Play and capture typed PCM samples and enumerate devices | Linux | Mock driver, Miri, fuzz replay, null PCM tests | MIT or Apache-2.0 |
| [kodecs-pipewire](kodecs-pipewire) [↗](https://crates.io/crates/kodecs-pipewire "crates.io") | Stream media, inspect the registry and handle SPA types | Linux | Rattle SPA and lease proofs, Miri, fuzz replay, local daemon tests | MIT |
| [kodecs-v4l](kodecs-v4l) [↗](https://crates.io/crates/kodecs-v4l "crates.io") | Capture video and drive memory-to-memory codecs | Linux | Rattle proofs, safe wrappers, Miri, fuzz replay, vivid and vicodec tests | MIT |
| [kodecs-vaapi](kodecs-vaapi) [↗](https://crates.io/crates/kodecs-vaapi "crates.io") | Encode and decode AVC/HEVC, encode AV1, import DMA-BUF | Linux (Intel/AMD) | Mock driver, Miri, Rattle DPBs, fuzz replay, GPU tests | BSD-3-Clause |
| [kodecs-nvenc](kodecs-nvenc) [↗](https://crates.io/crates/kodecs-nvenc "crates.io") | Encode and decode AVC/HEVC, decode AV1 into CUDA buffers | Linux (NVIDIA) | Rattle proofs, mock driver, model tests, Miri, fuzz replay, GPU tests | MIT |
| [kodecs-vkvideo](kodecs-vkvideo) [↗](https://crates.io/crates/kodecs-vkvideo "crates.io") | Encode and decode AVC and HEVC with Vulkan Video, download cropped NV12, import Vulkan images and DMA-BUF | Linux, Windows (Vulkan 1.3). HEVC encoding requires AMD RX 9070 with Mesa RADV 26.3.2 or later | Rattle proofs, mock driver, Miri, fuzz replay, GPU round trips against kodecs-h264, kodecs-h265 and FFmpeg, Vulkan validation | (MIT or Apache-2.0) and BSD-3-Clause |
| [kodecs-mediacodec](kodecs-mediacodec) [↗](https://crates.io/crates/kodecs-mediacodec "crates.io") | Android MediaCodec H.264/H.265 encode and decode, with AHardwareBuffer-backed output | Android API 28+ | Unconditional sans-IO state tests, Android device tests | MIT OR Apache-2.0 |
| [kodecs-mediafoundation](kodecs-mediafoundation) [↗](https://crates.io/crates/kodecs-mediafoundation "crates.io") | Encode and decode AVC/HEVC from memory or Direct3D 11 textures | Windows | Rattle proofs, Miri, fuzzed portable policy, live hardware tests | MIT or Apache-2.0 |
| [kodecs-videotoolbox](kodecs-videotoolbox) [↗](https://crates.io/crates/kodecs-videotoolbox "crates.io") | Apple VideoToolbox hardware H.264/H.265 encode and decode, I420 upload and retained NV12 surfaces | macOS, iOS | Rattle MIR proofs, Rust oracles, Miri, fuzz replay, Apple Silicon hardware round trips | (MIT or Apache-2.0) and BSD-3-Clause |

## Browser lab

The [browser lab](https://kodecs.kixel.me/lab/) runs on your own machine. Inspect H.264 or H.265 syntax, compare decoded H.264
pixels with WebCodecs, listen to Opus with simulated packet loss, or tune a live H.264 encoder.
On Linux, [build it](demo/README.md) from the workspace and open <http://127.0.0.1:8000> after starting the server.

```sh
nix develop .#demo --command just demo-build
python3 -m http.server --bind 127.0.0.1 --directory demo/dist
```

In the Nix shell, `just clippy` checks the `wasm32-unknown-unknown` target for `kodecs-aac`,
`kodecs-aec`, `kodecs-h264`, `kodecs-h265` (with and without `decode`), `kodecs-opus`, and `kodecs-yuv` (with and
without `+simd128`), and for `kodecs-flv`, `kodecs-mp4`, `kodecs-mpegts`, `kodecs-rtmp`, `kodecs-rtsp`, `kodecs-srt`,
and `kodecs-webrtc`. `kodecs-h264` is also checked as syntax only (`--no-default-features`) and
decode only (`--no-default-features --features decode`).
`just wasm-parity` (part of `just ci`) runs `kodecs-aac`, `kodecs-aec`, `kodecs-h264`, `kodecs-h265`,
`kodecs-opus`, `kodecs-yuv`, `kodecs-mp4` and `kodecs-webrtc` in Node, scalar and `+simd128`, and checks
that each gives the same answers as native Rust.
The [lab's](demo/wasm/src/lib.rs) and [logo's](site/wasm/src/lib.rs) Rust bindings each live in a separate Cargo workspace.

[`site/`](site/public) holds [kodecs.kixel.me](https://kodecs.kixel.me), which [`site.yml`](.github/workflows/site.yml) publishes from `main`
with the lab in it. `just site-test` fails when the page's crates, conformance
results, sizes or quoted source differ from this repository's.

```sh
nix develop .#demo --command just site-test  # build site/dist and drive it in headless Chromium
python3 -m http.server --bind 127.0.0.1 --directory site/dist
```

## Development

[`BENCHMARKS.md`](BENCHMARKS.md) compares H.264 Baseline and Main compression quality and
encode speed on 1, 2, 4, and 8 threads. It also reports H.264 and H.265 decode times, Opus
speed and RFC 8251 results, stripped native sizes for H.264, Opus, AAC, AEC, MP4, and WebRTC,
and WebAssembly sizes for H.264, H.265, Opus, AAC, AEC, YUV, MP4, and WebRTC. To include
H.265 native sizes from the same host, regenerate the report on Linux with
`nix develop --command just bench-report`.
Nightly holds native and WebAssembly sizes to [`scripts/size-budgets.json`](scripts/size-budgets.json).
For [browser timings, pixel comparisons and the full WASM module size](demo/README.md#browser-measurements),
run `nix develop .#demo --command just demo-test`.

Six unpublished workspace members are for testing and benchmarking only:

- [`kodecs-aac-harness`](kodecs-aac-harness) — checks AAC-LC and HE-AAC decoding against reference PCM, direct `f64` transforms and FFmpeg, and AAC-LC encoding against FFmpeg and quality bounds.
- [`kodecs-aec-harness`](kodecs-aec-harness) — checks echo cancellation, noise suppression and gain control in synthetic rooms, and measures native speed and WebAssembly size.
- [`kodecs-h264-harness`](kodecs-h264-harness) — checks H.264 conformance and encoder reconstructions, and benchmarks `kodecs-h264`'s decoder, parser and kernels.
- [`kodecs-h264-reference`](kodecs-h264-reference) — compares H.264 codecs with OpenH264, FFmpeg and x264, scores video quality with libvmaf, and checks H.265 parsing and decoding against FFmpeg.
- [`kodecs-opus-harness`](kodecs-opus-harness) — checks `kodecs-opus` bit for bit against C libopus 1.6.1.
- [`kodecs-rbsp-harness`](kodecs-rbsp-harness) — checks the shared start code search, bit reader, CABAC engine and escapes against the Rattle interpreter and scalar models.

Install [Quest](https://github.com/kixel-ai/quest/blob/main/SETUP.md) on the host and put `quest` on `PATH` before entering the Nix dev shell.
Run the following recipes from the checkout (see `just --list` for all recipes):

```bash
# Gate, verification and Rattle
nix develop --command just check           # lint, format, and compile checks (outside Windows, just test lints test targets)
nix develop --command just test            # tests, doctests, and lints of test, bench, and example targets
nix develop --command just ci              # like the queue, check changed crates since origin/main and their dependents
nix develop --command just ci --all --no-cache --no-phases  # run the full gate as Nightly does on Linux
nix develop --command just fix             # auto-fix lint, sort, shear, and formatting issues
nix develop --command just rattle-check    # fetch/verify MIR, proving unpublished changes
nix develop --command just rattle-prove    # refresh tracked mir/ records on x86-64 or ARM64 Linux, or ARM64 macOS
nix develop --command just rattle-package  # test materialized crates.io archives offline with plain Cargo

# Reference, fuzzing, benchmarks and semver
nix develop --command just reference       # check H.264 and H.265 against reference codecs on Linux, as just ci does when they change
nix develop --command just bench           # run swole benchmarks (pass a commit to compare against a baseline)
nix develop --command just fuzz <target>   # run libFuzzer on a target (--minimize to shrink its corpus)
nix develop --command just semver          # check released crates (all, or those named) against crates.io

# Hardware, sanitizers and interop (Linux, except videotoolbox)
nix develop --command just miri            # offline FFI tests and translated Rattle under Miri
nix develop --command just sanitize        # live FFI tests under ASan and LSan
nix develop --command just nvidia          # kodecs-nvenc NVENC/NVDEC tests on NVIDIA GPUs
nix develop --command just vaapi           # kodecs-vaapi tests on each Intel and AMD GPU
nix develop --command just vkvideo         # kodecs-vkvideo tests on an AMD RX 9070 with Mesa RADV
nix develop --command just v4l2            # kodecs-v4l tests against vivid and vicodec
nix develop --command just pipewire-1_0    # kodecs-pipewire tests against libpipewire 1.0
nix develop --command just videotoolbox    # lint and test kodecs-videotoolbox on macOS (--include-ignored for Apple Silicon hardware)
nix develop --command just interop         # RTMP, SRT and WebRTC against FFmpeg, libsrt and str0m
```

`just v4l2` and `just sanitize` need Linux with the `vivid` and `vicodec` modules loaded as [`.github/load-vivid.sh`](.github/load-vivid.sh) does, and read-write access to their `/dev/video*` nodes; without them the V4L2 tests fail.

`just vaapi` needs Linux with an Intel or AMD render node under `/dev/dri`, and brings its own libva, drivers, and FFmpeg from nixpkgs; without a node the tests fail.

`just vkvideo` tests both codecs, so it requires an AMD RX 9070 (PCI `1002:7550`) with Mesa RADV 26.3.2 or later. Other vendors are untested for decode. It brings its own Vulkan loader, Mesa drivers, validation layer, and FFmpeg. `KODECS_VKVIDEO_DEVICE` picks a render node.

On Windows, run `just ci` from Git Bash with the MSVC Rust toolchain plus `jq`, Python, `snek`, and the tools `quest`, `just`, `cargo-shear`, and `cargo-sort` on PATH, at the versions the [Nightly workflow](.github/workflows/nightly.yml)'s `windows` job pins. It skips the reference crate. For `just fuzz`, also run `rustup toolchain install nightly` and `cargo install --locked cargo-fuzz`, and install Visual Studio's C++ AddressSanitizer component.

The repository's shared files are available under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT). See each crate's `Cargo.toml` for its license and the crate directory for any additional notices.
