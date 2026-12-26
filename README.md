# kodecs

Rust codecs, media protocols and Linux device APIs. Each crate works independently of [MoQ](https://github.com/moq-dev/moq).

- **H.264** — clean-room Rust under MIT or Apache-2.0. Decode as fragments of a NAL unit arrive, down to the last complete macroblock. Verus proves parser bounds, reference picture invariants and motion compensation kernel contracts. The decoder matches [99/99 in-scope ITU-T H.264.1 streams](kodecs-h264-harness/tests/conformance.rs) bit for bit. In the same harness, OpenH264 [fails 43 streams](kodecs-h264-reference/tests/conformance.rs) and differs from FFmpeg on [9 of 10 High-profile 1080p captures](kodecs-h264-reference/tests/clips.rs).
- **Opus** — a Rust port of scalar libopus 1.6.1 with `#![forbid(unsafe_code)]`. The decoder matches it bit for bit on [12/12 RFC 8251 vectors](kodecs-opus-harness/tests/vectors.rs).
- **Linux hardware** — build without system development headers. ALSA, PipeWire, VA-API and NVIDIA libraries load at runtime with `dlopen`. V4L2 uses kernel ioctls directly.

There is no software decoder here for AV1 (including dav1d), H.265, VP9 or AAC.
See [llms.txt](llms.txt) for API conventions and tested entry points.

## Try the codecs

From the workspace, run either example with Cargo. Both generate their own inputs.

```sh
cargo run -p kodecs-h264 --example roundtrip
cargo run -p kodecs-opus --example roundtrip
```

The [H.264 example](kodecs-h264/examples/roundtrip.rs) compares decoded I420 with the encoder's reconstruction.
The [Opus example](kodecs-opus/examples/roundtrip.rs) conceals two lost stereo packets and trims codec delay.

<details>
<summary>Encode and decode a single gray I420 picture</summary>

Encode and decode a single gray I420 picture with [kodecs-h264](kodecs-h264/README.md#quick-start).

```rust
use kodecs_h264::{Decoder, Encoder, PlaneRef, encode::Config, split_annex_b};

fn main() -> Result<(), kodecs_h264::Error> {
    let mut encoder = Encoder::new(Config::new(16, 16, (30, 1)))?;
    let y = PlaneRef { data: &[128; 256], stride: 16, width: 16, height: 16 };
    let c = PlaneRef { data: &[128; 64], stride: 8, width: 8, height: 8 };
    let mut out = Vec::new();
    encoder.encode([y, c, c], false, &mut out)?;

    let mut decoder = Decoder::new();
    let mut stream = out.as_slice();
    while let Some(nal) = split_annex_b(&mut stream, out.len())? {
        decoder.unit(0).finish_with(nal)?;
    }
    let flush = decoder.flush();
    let picture = decoder.next_picture().unwrap();
    assert_eq!((picture.width(), picture.height()), (16, 16));
    flush?;
    Ok(())
}
```

</details>

<details>
<summary>Encode and decode 20 ms of stereo audio</summary>

Encode and decode 20 ms of stereo audio with [kodecs-opus](kodecs-opus/README.md#quick-start).

```rust
use kodecs_opus::{Application, Decoder, Encoder, Mapping};

fn main() -> Result<(), kodecs_opus::Error> {
    let mut encoder = Encoder::new(48_000, 2, Application::Audio)?;
    let mut decoder = Decoder::new(48_000, &Mapping::family0(2)?)?;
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

The table describes the workspace. Releases on crates.io are versioned independently and may lag behind.

| Crate | Capability | Platform | Safety and verification | License |
| --- | --- | --- | --- | --- |
| [kodecs-h264](kodecs-h264) [↗](https://crates.io/crates/kodecs-h264 "crates.io") | Parse and write AVC, decode progressive 8-bit 4:2:0 through High, encode Constrained Baseline | Rust | Verus, conformance, SIMD vs scalar tests | MIT or Apache-2.0 |
| [kodecs-h265](rattle/kodecs_h265) [↗](https://crates.io/crates/kodecs-h265 "crates.io") | Parse HEVC parameter sets and slice headers | Rust | Proven Rattle syntax, differential fuzzing | BSD-3-Clause |
| [kodecs-opus](kodecs-opus) [↗](https://crates.io/crates/kodecs-opus "crates.io") | Encode mono/stereo, decode multistream, inspect packets | Rust | Forbids unsafe, libopus comparisons | BSD-3-Clause |
| [kodecs-mpegts](kodecs-mpegts) [↗](https://crates.io/crates/kodecs-mpegts "crates.io") | Demux, packetize, recover clocks and schedule transport streams | Rust | Forbids unsafe, property tests | MIT or Apache-2.0 |
| [kodecs-rtmp](kodecs-rtmp) [↗](https://crates.io/crates/kodecs-rtmp "crates.io") | Serve, dial, publish and play RTMP | Rust | Bounded parsing, model tests, FFmpeg interop | MIT |
| [kodecs-srt](kodecs-srt) [↗](https://crates.io/crates/kodecs-srt "crates.io") | SRT live mode, handshakes, timed delivery and retransmission | Rust | Forbids unsafe, model tests, libsrt interop | Apache-2.0 |
| [kodecs-alsa](kodecs-alsa) [↗](https://crates.io/crates/kodecs-alsa "crates.io") | Stream PCM and enumerate devices | Linux | Miri and null PCM tests | MIT or Apache-2.0 |
| [kodecs-pipewire](kodecs-pipewire) [↗](https://crates.io/crates/kodecs-pipewire "crates.io") | Stream media, inspect the registry and handle SPA types | Linux | Miri and local daemon tests | MIT |
| [kodecs-v4l](kodecs-v4l) [↗](https://crates.io/crates/kodecs-v4l "crates.io") | Capture video and drive memory-to-memory codecs | Linux | Safe wrappers, vivid and vicodec tests | MIT |
| [kodecs-vaapi](kodecs-vaapi) [↗](https://crates.io/crates/kodecs-vaapi "crates.io") | Encode and decode AVC/HEVC, encode AV1, import DMA-BUF | Linux, Intel/AMD | Mock driver, Miri, DPB models, GPU tests | BSD-3-Clause |
| [kodecs-nvenc](kodecs-nvenc) [↗](https://crates.io/crates/kodecs-nvenc "crates.io") | Encode and decode AVC/HEVC, decode AV1 into CUDA buffers | Linux, NVIDIA | Mock driver, Miri, GPU tests | MIT |

## Development

The reproducible, on-demand performance, quality, and binary-size measurements are in
[`BENCHMARKS.md`](BENCHMARKS.md). Regenerate them with `nix develop --command just bench-report`.

Three workspace members are for testing and benchmarking only. [`kodecs-h264-harness`](kodecs-h264-harness) checks H.264 conformance and encoder reconstructions, and benchmarks kodecs-h264's decoder kernels.
[`kodecs-h264-reference`](kodecs-h264-reference) compares H.264 codecs with OpenH264, FFmpeg and x264, scores video quality with libvmaf, and checks H.265 parsing against FFmpeg.
[`kodecs-opus-harness`](kodecs-opus-harness) checks the Rust port against C libopus.

Install [Quest](https://github.com/kixel-ai/quest/blob/main/SETUP.md) on the host and put `quest` on `PATH` before entering the Nix dev shell.
Run the following commands from the checkout to use the same tools as the merge queue.

```bash
nix develop --command just check  # lint, format, and compile checks (outside Windows, just test lints the test targets)
nix develop --command just test   # tests, and lints of test, bench, and example targets
nix develop --command just verify # Verus proofs, Linux only
nix develop --command just ci     # like the queue, check changed crates since origin/main and their dependents, reusing cached passes
nix develop --command just ci --all --no-cache --no-phases  # run the full gate as Nightly does on Linux
nix develop --command just fix    # fix what the checks can
nix develop --command just reference  # test kodecs-h264-reference on Linux, where just ci only lints it
nix develop --command just nvidia # kodecs-nvenc's NVENC and NVDEC tests on Linux
nix develop --command just v4l2   # kodecs-v4l's tests against the kernel's virtual camera and codec
nix develop --command just vaapi  # kodecs-vaapi's tests on each Intel and AMD GPU
nix develop --command just miri   # the FFI crates' offline tests under Miri, on Linux
nix develop --command just sanitize  # the FFI crates' live tests under ASan and LSan
nix develop --command just semver # every released crate against crates.io
nix develop --command just interop  # kodecs-rtmp and kodecs-srt against FFmpeg and libsrt's srt-live-transmit over loopback
```

`just v4l2` and `just sanitize` need Linux with the `vivid` and `vicodec` modules loaded as [`.github/load-vivid.sh`](.github/load-vivid.sh) does, and read-write access to their `/dev/video*` nodes; without them the V4L2 tests fail.

`just vaapi` needs Linux with an Intel or AMD render node under `/dev/dri`, and brings its own libva, drivers, and FFmpeg from nixpkgs; without a node the tests fail.

On Windows, run `just ci` from Git Bash with the MSVC Rust toolchain plus `jq` and the tools `quest`, `just`, `cargo-shear`, and `cargo-sort` on PATH, at the versions the [Nightly workflow](.github/workflows/nightly.yml)'s `windows` job pins. It skips Verus and the reference crate. For `just fuzz`, also run `rustup toolchain install nightly` and `cargo install --locked cargo-fuzz`, and install Visual Studio's C++ AddressSanitizer component.

The repository's shared files are available under either [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT). See each crate's `Cargo.toml` for its license and the crate directory for any additional notices.
