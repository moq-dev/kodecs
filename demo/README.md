# kodecs browser lab

This directory contains a static, zero-backend browser lab. `just demo-build` emits the complete site to `demo/dist/`, including the isolated Rust/WASM wrapper, its size manifest, license notices, and short permissively licensed fixtures. The browser performs decoding and encoding locally. No API, relay, upload endpoint, or runtime server is required.

## Build and test

Run these commands from the repository root on Linux. The dedicated shell provides wasm-bindgen, Binaryen, snek tools, Bun, and a Linux-only Chromium package.

```sh
nix develop .#demo --command just demo-build
python3 -m http.server --bind 127.0.0.1 --directory demo/dist
```

Open <http://127.0.0.1:8000> in a browser with WebGL2. Use localhost or HTTPS for the microphone and WebCodecs. The included samples work without a microphone or local files.

- **Inspector** starts with a four-frame H.264 sample. Move the payload slider to see how many macroblocks are ready before each slice ends. The comparison needs a WebCodecs decoder for the stream's AVC profile. H.265 inspection covers syntax only. MP4 and fragmented MP4 files open through `kodecs-mp4`, which shows the pictures that the edit list presents and refuses a video track with several sample descriptions.
- **Opus playground** plays synthetic speech or your microphone. Add packet loss to hear concealment, then switch between raw and decoded audio.
- **Round-trip** encodes a moving pattern. Change the quantizer or target bitrate and compare picture quality, bitrate and frame sizes.

The wrapper has its own Cargo workspace at `demo/wasm/Cargo.toml`. wasm-bindgen and its lockfile stay isolated from the root workspace. If a codec graduates to native Rattle, `demo-build` runs the normal `just/rattle.py check` path before compiling.

## Browser measurements

Run `nix develop .#demo --command just demo-test` on Linux. It builds the site, serves it locally with the deployment headers and exercises all three tabs in headless Chromium.

The WASM decoder processed the four 318 × 178 pictures in [fixture.h264](web/assets/fixture.h264) in Chromium 159.0.8154.107. These measurements used [`e981dc96`](https://github.com/moq-dev/kodecs/commit/e981dc963aeeb9aaa48dd0408b3051688926180f) on an ARM Neoverse-V3 running Linux 6.18.68.

| Slice chunk | Median ms per clip | Range (ms) | I420 frames identical to WebCodecs |
| ---: | ---: | ---: | ---: |
| 1,200 bytes | 14.1 | 14.0–14.2 | 4/4 |
| 64 bytes | 14.6 | 14.4–14.8 | 4/4 |

The [test](tests/smoke.js) alternates chunk sizes for five measured runs each. Every replay starts a fresh Worker and WASM instance and checks all visible luma and chroma samples and their SHA-256 digests.

The inspector sums elapsed time in the first four WASM `Decoder.decode` calls, including input copies, chunk processing and any lazy compilation. Worker startup, syntax inspection, I420 output copies, hashing, WebCodecs and rendering fall outside that interval. Timings depend on the host and browser.

The full H.264, H.265, MP4 and Opus module measured **863,903 bytes** after `wasm-opt -Oz` and **344,295 bytes** with Brotli quality 11. These sizes exclude JS and fixtures. The build used Rust 1.98.1, wasm-bindgen 0.2.130 and Binaryen 133. For the smaller H.264 decode-only probe and native results, see the [benchmark report](../BENCHMARKS.md).

## Cloudflare Pages

Cloudflare Pages build workers do not provide this repository's Nix shell. Build the static artifact in CI or locally with `nix develop .#demo --command just demo-build`, then publish the resulting `demo/dist` directory with Wrangler.

```sh
nix develop .#demo --command just demo-build
nix shell nixpkgs#wrangler --command wrangler pages deploy demo/dist --project-name kodecs-browser-lab
```

[`web/_headers`](web/_headers) sets the Content Security Policy on Pages. A Pages project can also deploy an uploaded `demo/dist` artifact from CI.
