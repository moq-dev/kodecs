# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.12.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.12.0...kodecs-vaapi-v0.12.1) - 2027-01-02

### Added

- *(kodecs-vkvideo)* configurable encode queue depth and VA-API/Vulkan pipeline benchmarks ([#1085](https://github.com/moq-dev/kodecs/pull/1085))
- share H.264 and H.265 level selection and build Vulkan headers directly ([#1065](https://github.com/moq-dev/kodecs/pull/1065))

### Other

- *(vaapi)* move picture packing and surface tracking into Rattle ([#1082](https://github.com/moq-dev/kodecs/pull/1082))
- *(gate)* cut FFI Miri CPU and fix triggers ([#1025](https://github.com/moq-dev/kodecs/pull/1025))

## [0.12.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.11.0...kodecs-vaapi-v0.12.0) - 2027-01-01

### Added

- [**breaking**] remove legacy compatibility modes ([#926](https://github.com/moq-dev/kodecs/pull/926))
- *(kodecs-h265)* [**breaking**] let a PPS come before its SPS, over a shared CABAC engine ([#904](https://github.com/moq-dev/kodecs/pull/904))

### Fixed

- *(kodecs-vaapi)* refuse overflowing H.265 sizes, gate the packed PPS, and clamp an unknown framerate ([#979](https://github.com/moq-dev/kodecs/pull/979))

### Other

- Certify kodecs-h264 core with fallible_allocations in specs/Allows.antt ([#950](https://github.com/moq-dev/kodecs/pull/950))
- Fix kodecs-h265 writer validation and kodecs-mp4 poisoned-reader error (non-breaking) ([#847](https://github.com/moq-dev/kodecs/pull/847))
- Unify dual Rattle workspace layouts to top-level kodecs-* crates ([#894](https://github.com/moq-dev/kodecs/pull/894))

## [0.11.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.10.1...kodecs-vaapi-v0.11.0) - 2026-12-29

### Added

- *(kodecs-vaapi)* [**breaking**] replace raw libva exports and anyhow with typed APIs ([#830](https://github.com/moq-dev/kodecs/pull/830))
- *(kodecs-h265)* [**breaking**] make parser API presence-safe and staged ([#790](https://github.com/moq-dev/kodecs/pull/790))

### Other

- Proven Rattle H.265 header writer in kodecs-h265 and VA-API migration ([#796](https://github.com/moq-dev/kodecs/pull/796))
- Proven Rattle H.265 DPB in kodecs-h265 and VA-API migration ([#795](https://github.com/moq-dev/kodecs/pull/795))
- audit and refresh workspace documentation ([#793](https://github.com/moq-dev/kodecs/pull/793))
- Decode H.264 streams whose SPS understates level_idc ([#789](https://github.com/moq-dev/kodecs/pull/789))

## [0.10.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.10.0...kodecs-vaapi-v0.10.1) - 2026-12-28

### Other

- updated the following local packages: kodecs-h264

## [0.10.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.9.0...kodecs-vaapi-v0.10.0) - 2026-12-28

### Added

- [**breaking**] graduate kodecs-h265 and rbsp from rattle2 as native Rattle ([#642](https://github.com/moq-dev/kodecs/pull/642))

## [0.9.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.8.2...kodecs-vaapi-v0.9.0) - 2026-12-28

### Added

- *(h264)* [**breaking**] decode whole access units, name planes, borrow parser units, and report keyframes ([#729](https://github.com/moq-dev/kodecs/pull/729))
- *(h264)* share one Rattle-proven DPB between kodecs-h264 and kodecs-vaapi ([#730](https://github.com/moq-dev/kodecs/pull/730))

### Fixed

- *(kodecs-vaapi)* require kodecs-h265 0.4.4 so release-plz raises the floor ([#739](https://github.com/moq-dev/kodecs/pull/739))

### Other

- Unify H.264/H.265 POC derivation and access-unit boundary framing in kodecs-h264 and kodecs-h265 ([#736](https://github.com/moq-dev/kodecs/pull/736))
- *(h264)* parse slice headers without unescaping the slice data ([#731](https://github.com/moq-dev/kodecs/pull/731))
- upgrade klaw dev-dependency to 0.8 ([#726](https://github.com/moq-dev/kodecs/pull/726))

## [0.8.2](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.8.1...kodecs-vaapi-v0.8.2) - 2026-12-27

### Other

- Fix VA-API wedged-surface destroy, silent decoder poisoning, DPB edge cases, and #677 FFI guardrails ([#706](https://github.com/moq-dev/kodecs/pull/706))
- Collapse kodecs-vaapi private buffer wrappers, GenericValue, and strided plane helpers ([#677](https://github.com/moq-dev/kodecs/pull/677))

## [0.8.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.8.0...kodecs-vaapi-v0.8.1) - 2026-12-27

### Other

- Recover wedged VA-API contexts, poison sessions on ambiguous sync failure, and reject odd 4:2:0 dimensions ([#673](https://github.com/moq-dev/kodecs/pull/673))
- Fix H.264 VA-API state rollback, multi-slice boundaries, gap POC wraparound, and MMCO bounds ([#663](https://github.com/moq-dev/kodecs/pull/663))
- Adopt klaw 0.7 cover, ReplayCx::require, parallel, and quotient features across models ([#666](https://github.com/moq-dev/kodecs/pull/666))
- Roll back H.265 VA-API DPB on failed non-IRAP slices and fix post-EOS RASL flag precedence ([#662](https://github.com/moq-dev/kodecs/pull/662))

## [0.8.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.7.1...kodecs-vaapi-v0.8.0) - 2026-12-26

### Added

- Pipeline encoder and decoder submission with bounded queueing and typed
  backpressure errors.
- Decoder limits and `Decoded` metadata for CPU readback.

### Changed

- **Breaking:** Replace synchronous encode and decode calls with `submit`,
  `receive`, and `flush`.
- **Breaking:** `DecodeError` now exposes `kind` and its source instead of the
  old public error and frame fields, and `decode::Config` is non-exhaustive.
- **Breaking:** Restore `encode::Config::new` with public fields and mark the
  configuration non-exhaustive. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** Add `submit_nv12`, returning `kodecs_vaapi::Error`, in place of
  `encode_nv12`.

## [0.7.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.7.0...kodecs-vaapi-v0.7.1) - 2026-12-24

### Other

- updated the following local packages: kodecs-h264

## [0.7.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.6.1...kodecs-vaapi-v0.7.0) - 2026-12-23

### Added

- *(kodecs-vaapi)* [**breaking**] return what callers need from encode and probe ([#482](https://github.com/moq-dev/kodecs/pull/482))

### Fixed

- *(kodecs-vaapi)* [**breaking**] keep pictures valid and accounted for ([#475](https://github.com/moq-dev/kodecs/pull/475))
- *(kodecs-vaapi)* pass the ITU H.264 streams on Intel and AMD ([#460](https://github.com/moq-dev/kodecs/pull/460))

## [0.6.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.6.0...kodecs-vaapi-v0.6.1) - 2026-12-22

### Other

- updated the following local packages: kodecs-h264

## [0.6.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.5.1...kodecs-vaapi-v0.6.0) - 2026-12-20

### Added

- *(kodecs-vaapi)* [**breaking**] add low-latency AV1 hardware encoding ([#412](https://github.com/moq-dev/kodecs/pull/412))

### Other

- adapt RTMP, SRT and VA-API history models to Klaw 0.6 ([#406](https://github.com/moq-dev/kodecs/pull/406))
- Bound kodecs-vaapi's Intel iHD H.264 VBR burst rate on still-to-busy transitions ([#378](https://github.com/moq-dev/kodecs/pull/378))

## [0.5.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.5.0...kodecs-vaapi-v0.5.1) - 2026-12-17

### Other

- updated the following local packages: kodecs-h264

## [0.5.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.4.2...kodecs-vaapi-v0.5.0) - 2026-12-14

### Added

- expand nightly fuzz targets across codecs, protocols, and FFI parsers ([#286](https://github.com/moq-dev/kodecs/pull/286))
- *(kodecs-h265)* [**breaking**] bound parsing with byte budgets and level limits, and take kodecs-h264's syntax alone ([#255](https://github.com/moq-dev/kodecs/pull/255))

### Fixed

- *(kodecs-vaapi)* [**breaking**] return the pictures due with a failed access unit ([#320](https://github.com/moq-dev/kodecs/pull/320))
- *(kodecs-vaapi)* [**breaking**] soundness, leaks, and an offline VaApi mock ([#254](https://github.com/moq-dev/kodecs/pull/254))

### Other

- Model-check kodecs-vaapi H.264 and H.265 DPBs with klaw::history ([#310](https://github.com/moq-dev/kodecs/pull/310))
- *(kodecs-vaapi)* pass the DRM PRIME 2 descriptor straight to libva ([#306](https://github.com/moq-dev/kodecs/pull/306))
- audit crate guides, downstream use and rustdoc coverage ([#289](https://github.com/moq-dev/kodecs/pull/289))
- add Nightly Miri, ASan/LSan, semver checks, and bindgen layout assertions ([#288](https://github.com/moq-dev/kodecs/pull/288))

### Changed

- **Breaking:** `OpenDrmDisplayError::LibvaUnavailable` carries a `LoadError` naming the file or symbol the loader could not find, rather than a `&'static str`. A libva missing any symbol the crate calls now fails to load instead of panicking on the first call to it. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** `Decoder::decode` returns `DecodeError`, and `DecodeExportedError::Decode` holds a `DecodeError<ExportedFrame>`, carrying the pictures that came due before the access unit failed. They used to stay queued until a call succeeded, so a stream whose every access unit failed held one more GPU surface per call. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** `Surface` no longer implements `AsMut` for its memory descriptor, which let safe code replace or close a DMA-BUF's descriptors while the surface still read them.

### Fixed

- A render node whose `vaInitialize` fails no longer leaks libva's display context, so probing every node no longer leaks one per node that is not VA-API's.
- Decoder surfaces are allocated with the export usage hint, since decoded pictures leave as DMA-BUFs.
- Stacked Borrows violations in DMA-BUF import, the video processor's pipeline parameters, and buffer creation, a coded buffer that could be mapped twice or read after its unmap, sizes and lengths that wrapped when cast for libva, a panic formatting a non-UTF-8 libva error, and an encoder left without its input surface after a panic mid-frame.

## [0.4.2](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.4.1...kodecs-vaapi-v0.4.2) - 2026-12-13

### Other

- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.4.0...kodecs-vaapi-v0.4.1) - 2026-12-07

### Other

- move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.3.4...kodecs-vaapi-v0.4.0) - 2026-12-07

### Added

- *(kodecs-vaapi)* [**breaking**] named encode::Config, typed export errors, cloneable Display ([#184](https://github.com/moq-dev/kodecs/pull/184))

### Changed

- **Breaking:** `encode::Config` is a plain struct again: `#[non_exhaustive]` and the positional `Config::new` are gone, so build it as a struct literal naming every field, like `decode::Config`. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** `Display` is a cheap-clone handle. `Display::open_drm_display` and `Display::open` return `Display` rather than `Arc<Display>`, and `Display::create_surfaces`, `Surface::display`, `vpp::Processor::with_display`, `vpp::Processor::display`, `DmaBuf::import`, and `encode::probe` take or return `Display` or `&Display`, and `Display::ptr_eq` replaces `Arc::ptr_eq`.
- **Breaking:** `decode::Decoder::decode_exported` returns `DecodeExportedError`, telling an access unit that did not decode (`Decode`) from pictures that decoded but would not export (`Export`), and `flush_exported` returns `ExportError` (`Sync`, `ExportPrime`, `UnexpectedFourcc`). On an export failure the batch stays queued, less a picture whose `Sync` reports it failed to decode, so the next `decode` or `flush` downloads it instead of dropping it.

## [0.3.4](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.3.3...kodecs-vaapi-v0.3.4) - 2026-12-06

### Other

- *(kodecs-vaapi)* delete unused upstream copies and the crate-wide allow ([#171](https://github.com/moq-dev/kodecs/pull/171))

## [0.3.3](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.3.2...kodecs-vaapi-v0.3.3) - 2026-12-05

### Other

- Drop dead encoder branches and duplicate test fixtures from kodecs-vaapi ([#159](https://github.com/moq-dev/kodecs/pull/159))

## [0.3.2](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.3.1...kodecs-vaapi-v0.3.2) - 2026-12-05

### Other

- size the coded buffer so no picture can overflow it ([#144](https://github.com/moq-dev/kodecs/pull/144))
- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.3.0...kodecs-vaapi-v0.3.1) - 2026-12-04

### Other

- updated the following local packages: kodecs-h264

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.2.1...kodecs-vaapi-v0.3.0) - 2026-12-04

### Added

- *(kodecs-h264)* [**breaking**] parse 0.1's scope again and check decoder scope apart ([#118](https://github.com/moq-dev/kodecs/pull/118))
- *(kodecs-vaapi)* [**breaking**] bound the rate controller's quantizer with encode::Config::qp ([#107](https://github.com/moq-dev/kodecs/pull/107))

### Other

- Allowlist checked-in bindgen bindings in kodecs-vaapi ([#119](https://github.com/moq-dev/kodecs/pull/119))
- run the hardware tests on each Intel and AMD render node (just vaapi) ([#121](https://github.com/moq-dev/kodecs/pull/121))

### Changed

- **Breaking:** `encode::Config::qp` sets the quantizers the rate controller picks from, `DEFAULT_MIN_QP..=MAX_QP` (24 to 51, both now public) by default. A ceiling below 51 keeps a still, detailed picture's IDRs sharp by spending past the bitrate. `Encoder::new` refuses a range past 51, an empty one, or one ending at 0, which libva reads as no ceiling.
- **Breaking:** `encode::Config` is `#[non_exhaustive]`, so the next field won't break callers. Build it with the new `Config::new` and set the public fields after it; see [MIGRATE.md](MIGRATE.md).
- The H.264 decoder checks the SPS of each slice with kodecs-h264's `Sps::check_decoder_scope`,
  since the parser now takes interlaced, high bit depth, 4:2:2, and 4:4:4 streams. It refuses
  their slices, and SP, SI, and data partition A slices, and resumes once the stream sends a
  sequence it decodes.

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-vaapi-v0.2.0...kodecs-vaapi-v0.2.1) - 2026-12-03

### Added

- *(kodecs-vaapi)* move onto kodecs-h264 0.2, dropping interlaced decode

### Fixed

- *(kodecs-vaapi)* keep H.264 framerate 0 encoding, and require kodecs-h264 0.2.1
- *(kodecs-vaapi)* drop the cached H.264 parameter sets when one is refused, and charge a unit's whole Annex B length
- *(kodecs-vaapi)* charge each H.264 unit's padding to its SPS budget, and pick a level that admits the frame's shape

### Other

- Share one Annex B splitter between kodecs-h264 and kodecs-h265 ([#104](https://github.com/moq-dev/kodecs/pull/104))
- Merge remote-tracking branch 'origin/main' into HEAD
- say the encoder's device auto-pick checks the frame size
- move the size limits changelog entries under Unreleased
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge main: rely on kodecs-h264's per-id parameter set eviction
- check the size limits on every encoding render node
- report and enforce the encoder's surface size limits

### Changed

- **Breaking:** `encode::probe` takes an `&Arc<Display>` and returns the driver's encode size `Limits` (minimum and maximum width and height, each `None` where the driver names none) instead of `()`. `Limits::check` compares a frame size against them at the size the frame is coded at.
- `Encoder::new` refuses a frame outside the driver's size limits with an error naming the limit, instead of the driver's opaque one, and its device auto-pick skips a node whose limits exclude the frame.
- Parses and writes H.264 with kodecs-h264 0.2, which is MIT OR Apache-2.0. The encoder's headers are unchanged byte for byte, except that a frame too wide or tall for a level's side limit (A.3.1) now picks a higher level, such as 5 instead of 4 for 4352x240. H.264 `Encoder::new` now fails on a frame larger than level 6.2 allows. The H.264 decoder drops its interlaced (field) reference handling: interlaced streams were already refused, and now fail at their SPS, as do streams outside progressive 8-bit 4:2:0 up to High profile and streams beyond their level's limits. A malformed NAL unit fails the access unit instead of silently ending it.

## [0.2.0](https://github.com/moq-dev/kodecs/compare/8c81ab5976005d17ef78b751a359ccc937b7a54a...kodecs-vaapi-v0.2.0) - 2026-12-03

### Added

- *(kodecs-h264)* [**breaking**] write the clean syntax, delete the cros-codecs code, relicense

### Fixed

- `Image` no longer hands out `&mut [u8]` from a shared `Surface` borrow, which let safe code alias one derived surface's pixels mutably. Writing goes through the new `ImageMut`, which borrows the surface mutably, unmaps its buffer before `vaPutImage`, and reports a failed `put` instead of dropping it.
- `Encoder::encode_nv12` no longer reads the input surface back (`vaGetImage`) or queries the image formats on every frame, and no longer panics on a plane whose last row is shorter than its pitch. A 1080p frame encodes about 1 ms faster on an RX 9070 and an Arrow Lake iGPU.
- A driver returning an invalid image mapping, a null coded segment, a negative fd, more export objects or list entries than fit, or a layer naming a missing object is an error instead of a panic or undefined behavior, and surface attribute queries no longer write through a shared reference.
- The decoders fail a picture whose order count overflows `i32` instead of panicking in debug builds, and an H.264 frame_num gap invents at most `max_num_ref_frames` pictures instead of up to MaxFrameNum per slice.
- The H.264 decoder releases a picture as soon as the SPS's reorder limit allows, as the H.265 decoder already did, instead of holding it until a later picture needs its frame buffer. A stream without reordering, such as openh264's, comes out as it decodes rather than one access unit late. A stream that reorders more than its VUI declares raises the limit for itself, up to the DPB size.

### Changed

- **Breaking:** `Image` is read-only (`AsRef` only); write through `ImageMut::create_uninitialized(&mut surface, format)` and finish with `put`. `Image::derive_from` borrows its surface mutably, since the view is the surface's own memory, and `Picture::derive_image` is gone.
- **Breaking:** `encode::Config::gop` is a `NonZeroU32`, and `Encoder::new` refuses an odd or empty frame size.
- Moved into [moq-dev/moq](https://github.com/moq-dev/moq) from [moq-dev/vaapi](https://github.com/moq-dev/vaapi), whose history covers 0.2.1 and earlier.
- Logs through `tracing` instead of `log`.
