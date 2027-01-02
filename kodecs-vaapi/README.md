# kodecs-vaapi

Encode H.264, H.265 and AV1 and decode H.264 and H.265 on Linux with Intel
or AMD GPUs. The crate loads VA-API at runtime and builds without libva headers.

Offline tests use a mock driver and Miri to check resource lifetimes and error paths.
kodecs-h264 and kodecs-h265 prove their decoded picture buffers in Rattle, and
fuzz targets exercise both decoders. `just vaapi` checks conformance and compares decoded pictures
with FFmpeg on Intel and AMD hardware. Results and limitations are below.

Derived from
[discord/cros-libva @ discord-0.0.13](https://github.com/discord/cros-libva/tree/discord-0.0.13)
and
[discord/cros-codecs @ discord-0.0.5](https://github.com/discord/cros-codecs/tree/discord-0.0.5)
(both BSD-3-Clause), themselves forks of ChromiumOS's
[cros-libva](https://github.com/chromeos/cros-libva) and
[cros-codecs](https://github.com/chromeos/cros-codecs), respectively.

Use `submit_nv12` or `submit_dmabuf` to queue encoder input and `submit` for
one Annex-B decoder access unit. Receive into a reusable vector or export
decoded surfaces as DMA-BUFs. Both queues default to depth one. Increase
`queue_depth` to overlap CPU work with GPU processing. The [migration guide](MIGRATE.md)
covers draining, input ownership, error recovery and upgrading from
[`moq-vaapi`](https://github.com/moq-dev/vaapi).

Use an opaque `Display` with `encode::probe`, `decode::probe` and `vpp::probe`
to select a device. The [0.11 migration guide](MIGRATE.md#010-to-011)
covers typed errors and the replacements for the raw libva bindings.
Only `encode::Error::Refused` indicates an input layout or conversion that
can be retried through CPU upload.

Encoder render or end failures discard the failed picture and every picture already
pending, release their input shares, rebuild the context, and make the next
encoder picture an IDR. A failed surface sync is recovered only when a status
query reports `Ready` or `Skipped`. An ambiguous status poisons the session and
requires the caller to recreate it before more submissions.

## What it does

- **AV1 Main profile encode** produces 8-bit 4:2:0 OBUs, with a sequence
  header at each keyframe and one reference for low-delay inter frames.
  A single tile can be up to 4096 pixels wide and cover 4096 × 2304 pixels
  in area, including superblock padding. Portrait frames can exceed 2304
  rows. Use `encode::probe`, `Limits::visible_alignment` and `Limits::check`
  to check the driver’s requirements (64 × 16 on the Radeon 890M).
  The initial level and tier stay fixed across bitrate changes. To stay
  within the signaled level, respect its bitrate limit or reopen the encoder.
  AV1 decoding is unsupported.
- **H.264 and H.265 encode** over VA-API: an Annex-B elementary stream out
  (packed parameter sets, low-latency IPPP, the color space labelled in the VUI).
  The encoder uses VBR with the configured bitrate as its peak on Intel iHD when
  available. H.264 targets 90% of that peak and H.265 targets 100%. Other drivers
  use CBR. The bitrate can change between frames. H.265 is Main
  profile with its VPS, SPS, PPS, and slice headers written by the proven
  `kodecs-h265` core, its coding tools following what the driver reports, and its coded size following the
  driver's surface alignment, so the crop holds on radeonsi, which rewrites the
  SPS at that alignment. Three inputs:
  tightly-packed NV12 from the CPU, an NV12 DMA-BUF at the encoder's size
  encoded in place, and any other importable DMA-BUF (packed RGB, YUYV, NV12
  at another size or in another color space) converted and scaled into the
  encoder's surface on the GPU. NV12 and BGRX input are tested; the other
  formats go through the same video processor call untested.
  Checked on Intel Meteor Lake (iHD 26.1.5) by decoding with ffmpeg: luma
  above 35 dB PSNR against the source, and RGB converted to BT.601 and BT.709
  to within a few code values. Run `just vaapi` to execute the hardware suite
  across every Intel and AMD render node, checking H.264/H.265 settled rate
  stays at most 25% above target before and after a 2 Mbps to 250 kbps change
  (passing on Intel Arrow Lake iHD 26.3.5 and AMD Radeon RX 9070 radeonsi /
  Mesa 26.2.5), H.265 low-QP regressions, and AV1 encode with the default
  `32..=255` qindex range.
- **DMA-BUF import and video post-processing.** `vpp::Processor::import`
  wraps a DMA-BUF without copying it. `upload` accepts tightly packed pixels
  in a `dmabuf::Format`. Both return a `vpp::Frame`. Use `blit` to scale,
  convert or re-tile, then `Frame::into_dmabuf` to export. `resize` scales
  into NV12 surfaces it recycles for the last eight sizes. Its
  `decode::ExportedFrame` lends objects and layers and supports CPU download.
- **H.264 and H.265 decode** over VA-API: one Annex-B access unit in,
  tightly-packed NV12 out, with in-stream parameter sets, a conformant DPB, and
  mid-stream resolution changes. H.264 covers reference marking, reordering,
  and frame\_num gaps; H.265 covers reference picture sets, long-term
  references, open-GOP CRA pictures, and dependent slice segments, and puts a
  picture out as soon as the SPS's reorder limit allows, so a stream without
  B-frames comes out with no delay. H.265 is the Main profile, plus Main 10 and
  Main Still Picture streams that hold 8-bit samples. Progressive 8-bit 4:2:0
  only, with right/bottom cropping supported and left/top cropping rejected.
  H.264 was verified bit-exact against ffmpeg's software decoder on Intel
  Meteor Lake (iHD 26.1.5) for constrained baseline, main with B-frames, high at
  720p, and a cropped non-macroblock-aligned size. Both codecs, coded by x264
  and x265 with B-frames at 320x240 and cropped at 852x478, run bit-exact as a
  test wherever ffmpeg and a VA-API device are both present, and pass on Intel
  Arrow Lake (iHD 26.1.2) and AMD Radeon RX 9070 (radeonsi, Mesa 26.0.8).
  `just vaapi` also decodes the 99 progressive 8-bit 4:2:0 ITU H.264
  conformance streams: all but CVFC1_Sony_C, which crops its left and top
  edges, are bit-exact on Intel Arrow Lake (iHD), AMD Radeon RX 9070 and Radeon
  610M (radeonsi, Mesa 26.3.1).
- **Checked-in bindings from pinned headers.** [`bindgen.sh`](./bindgen.sh)
  fetches the headers of the libva release it pins and generates
  [`src/bindings/libva.rs`](./src/bindings/libva.rs) from them, limited to the
  functions, types, and constants the crate names. The output is
  checked in, so building the crate needs **no libclang or libva-dev**.
  For Git builds, [build.rs](./build.rs) uses Python and snek to translate the
  Rattle core. The crates.io archive includes the generated Rust and the build
  script verifies it offline with plain Cargo. A system libva update cannot
  change the pinned bindings. The file is portable: fixed-width C types, and any VPP struct
  whose padding libva sizes by pointer width carries both layouts under a
  `cfg`. Its layout assertions hold the x86_64 Linux ABI, so they compile only
  in that target's tests.
- **Loads system libva at runtime on Linux.** The generated `Va` function table
  loads `libva` / `libva-drm` with `libloading`. Building needs no system libva,
  and a binary can start without it; opening a display reports a missing driver
  or library, or a libva too old to have every symbol the crate calls. Off Linux
  the crate compiles empty (`#![cfg(target_os = "linux")]`) and pulls in no
  dependencies, so its tests run only on Linux.
- **Tested offline against a fake driver.** Every libva call goes through the
  display's `VaApi` table, which unit tests replace with a fake (`src/mock.rs`),
  so drop order, error paths, and what the driver reads through each pointer run
  in `just ci` without a GPU. The fake also decodes, checking each picture's
  parameters against the surfaces it made, and `fuzz/` drives the H.264 and
  H.265 decoders over it with hostile streams.

## Upstream

Last checked **2026-12-04**, starting from the Discord vendor baselines:

| Source | Vendored baseline | ChromeOS default branch checked |
| --- | --- | --- |
| cros-libva | [`discord-0.0.13`, `896a248e`](https://github.com/discord/cros-libva/commit/896a248e003caae7a7120812f7eaa423c93a920d) | [`59384456ac2ae78c0c3e5515f41ef1efd9b802cf`](https://github.com/chromeos/cros-libva/commit/59384456ac2ae78c0c3e5515f41ef1efd9b802cf) |
| cros-codecs | [`discord-0.0.5`, `9cdecb19`](https://github.com/discord/cros-codecs/commit/9cdecb192ee3682950d02bd80a7f106163531b76) | [`a050c6cde530e563197ee9e3e72ab01f48a0c41f`](https://github.com/chromeos/cros-codecs/commit/a050c6cde530e563197ee9e3e72ab01f48a0c41f) |

The forks diverge, so compare commits reachable from the checked head but not
the baseline, rather than replacing Discord's additions with the upstream tree.
Copied code this crate doesn't use is deleted rather than kept for parity, so a
fix to it upstream doesn't apply here.
The 2026-10-31 run checked all five cros-libva commits and the one cros-codecs
commit below. On 2026-12-04 neither ChromeOS head had moved, and Discord's
`discord-*` branches had nothing past the baselines.

| Commit | Disposition |
| --- | --- |
| cros-libva [`838808ce`](https://github.com/chromeos/cros-libva/commit/838808cebfeff64f5c3543c873dbc604857b3702), protected-content headers | Not needed: no protected-content consumer or Android build in this crate. |
| cros-libva [`89454d66`](https://github.com/chromeos/cros-libva/commit/89454d660411627a4a463116fdea00ac1ac888bc), explicit image lifetimes | Already present in `Image::create_from` and `Image::derive_from`. |
| cros-libva [`9f3c0d92`](https://github.com/chromeos/cros-libva/commit/9f3c0d9264ec04b4fa792764178b879341ce33b1), packed-header bindings | Already present in the `bindgen` allowlist and the H.264 encoder. Packed headers use the crate-private `create_bytes` helper. |
| cros-libva [`ed9c63b7`](https://github.com/chromeos/cros-libva/commit/ed9c63b743ce9490e1079a8b0c1a24b8e879324f), borrowed input buffers | The crate-private `create_bytes(&[u8])` helper borrows input through the synchronous `vaCreateBuffer` call. This changes no public API. |
| cros-libva [`59384456`](https://github.com/chromeos/cros-libva/commit/59384456ac2ae78c0c3e5515f41ef1efd9b802cf), libva 2.23 VP9 fields | Not applicable: the codec drivers support only H.264 and H.265, and the VP9 buffers were since removed. |
| cros-codecs [`a050c6cd`](https://github.com/chromeos/cros-codecs/commit/a050c6cde530e563197ee9e3e72ab01f48a0c41f), release log filtering | Ported: remove `log/release_max_level_debug`, which conflicts with a consumer selecting another release level. The crate now logs through `tracing`. |

GitHub's published security-advisory endpoints for
[chromeos/cros-libva](https://github.com/chromeos/cros-libva/security/advisories),
[chromeos/cros-codecs](https://github.com/chromeos/cros-codecs/security/advisories),
[discord/cros-libva](https://github.com/discord/cros-libva/security/advisories), and
[discord/cros-codecs](https://github.com/discord/cros-codecs/security/advisories)
all returned empty lists on 2026-12-04. GitHub's global Rust advisory queries for
`cros-libva` and `cros-codecs` also returned none. This records the published
advisories checked, not a guarantee that no undisclosed vulnerabilities exist.

## Layout

- `src/`: libva bindings (`bindings`, `display`, `surface`, `buffer`, ...), the
  H.265 DPB from `kodecs_h265::dpb`, which uses kodecs-h265 syntax parsing, the H.265
  header packing (`encode/h265.rs`; `kodecs-h265` writes the headers), the thin encode
  and decode drivers (`encode`, `decode`), DMA-BUF import (`dmabuf`), video
  post-processing (`vpp`), and the color space both share (`color`). kodecs-h264
  supplies both the H.264 syntax and the H.264 DPB.
- `libva-wrapper.h` and [`bindgen.sh`](./bindgen.sh): what generates
  `src/bindings/libva.rs`.

Regenerate the bindings with bindgen-cli and rustfmt on the PATH, after bumping
the script's `tag` to move to a newer libva or adding a newly used libva symbol to
its allowlists:

```sh
nix develop --command nix shell nixpkgs#rust-bindgen --command ./bindgen.sh
```

## Licensing

BSD-3-Clause (see [`LICENSE`](./LICENSE)). Vendored upstreams keep their notices:
[`LICENSE.cros-codecs`](./LICENSE.cros-codecs), and the libva headers the
bindings are generated from under [`LICENSE.libva`](./LICENSE.libva) (MIT).
