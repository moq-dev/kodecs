# Platform and cross-vendor hardware video backends

## Goal

Own the four remaining hardware video codec backends named in `VISION.md`
(`kodecs-videotoolbox`, `kodecs-mediafoundation`, `kodecs-vkvideo`, and
`kodecs-mediacodec`) as independent, MoQ-free crates in `kodecs` alongside
`kodecs-vaapi`, `kodecs-nvenc`, and `kodecs-v4l`, built as thin zero-C-header
FFI shells over shared proven Rattle bitstream and DPB cores (`kodecs-h264`,
`kodecs-h265`) with typed misuse-proof Rust APIs.

Non-goals: migrating `moq-dev/moq`'s `moq-video` onto these crates before they
land and publish here (downstream adoption stays in `moq-dev/moq/quest/` per
`AGENTS.md`); wrapping Apple AudioToolbox or Windows Media Foundation *audio*
codecs (`kodecs-opus` and `kodecs-aac` already cover pure-Rattle audio across
every platform with zero OS framework glue); creating a speculative
`kodecs-media` or `kodecs-dlopen` umbrella crate (`VISION.md` anti-goal).

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass):

- ✅ Extract and own all four remaining `VISION.md` hardware video backends
  (`kodecs-videotoolbox`, `kodecs-mediafoundation`, `kodecs-vkvideo`,
  `kodecs-mediacodec`) as thin, zero-C-header, MoQ-independent crates in
  `kodecs`, referencing the battle-tested platform quirks already proven in
  `moq-dev/moq/rs/moq-video` rather than leaving ~300 KiB of reusable hardware
  codec FFI locked inside `moq-video` (rejected: leaving non-Linux and Vulkan
  Video hardware codecs inside `moq-video` indefinitely; bundling audio OS
  frameworks alongside pure-Rattle `kodecs-opus` and `kodecs-aac`).
- ✅ Revisit and supersede closed
  [#656](https://github.com/moq-dev/kodecs/issues/656) for `kodecs-vkvideo`:
  `#656` was closed specifically as premature before shared Rattle `Dpb<H>`
  landed. Both `kodecs-h264::dpb::Dpb<H>` and `kodecs-h265::Dpb<H>` plus
  header writers now exist on `main`, and
  `moq-dev/moq`'s `rs/moq-video/src/encode/backend/vulkan/` already proved the
  runtime-loaded RADV Vulkan Video H.264/H.265 encoder in production. Scope v1
  of `kodecs-vkvideo` to encode first so it lands cleanly as `[M]`, with
  stateless Vulkan Video decode planned as a follow-up once the crate proves
  itself on real GPUs (rejected: keeping Vulkan Video encode trapped in
  `moq-video` duplicating H.264/H.265 parameter-set/DPB logic; bundling encode
  and decode into one `[L]` monolith).

Shared rules for every child crate:

- **MoQ-independent and misuse-proof**: zero MoQ concepts or `anyhow` in public
  APIs; use typed configs (`NonZeroU32` dimensions and frame rates, typed
  `Codec`, `RateControl`, `Applied`, and pixel/surface descriptors) matching
  `kodecs-vaapi` (`#830`) and `kodecs-nvenc` (`#814`).
- **Zero C headers and zero `bindgen`**: bind Apple frameworks via `objc2-*`,
  Windows Media Foundation / D3D11 via `windows`, Vulkan via runtime-loaded
  `ash::Entry::load()`, and Android NDK via `ndk` gated on
  `target_os = "android"`, so every crate builds on every developer machine with
  no system SDK headers.
- **Zero-copy surface interop without leaky defaults**: hide raw OS/GPU
  pointers behind typed RAII wrappers while providing explicit zero-copy
  surface interop (`CVPixelBuffer`, `ID3D11Texture2D`, Vulkan/DMA-BUF external
  memory, `AHardwareBuffer`).
- **Cross-platform CI compatibility**: keep pure config, framing, rate-control,
  and state-machine unit tests unconditional (not platform-cfg'd away) so Linux
  merge-queue `swole test` (`just/gate.just:386-393`) executes real unit tests
  for every workspace member without special-case empty-crate skips. Keep
  device-requiring hardware tests `#[ignore = "requires ..."]` and failing
  loudly when their prerequisite is absent (`AGENTS.md`).
- **Offline packaging, release-plz, & docs**: add a `[[package]]` entry with
  `release = false` in `.release-plz.toml` (not `publish = false` in
  `Cargo.toml`, per `.release-plz.toml`, because crates.io Trusted Publishing
  cannot create a new crate on first publish), update root `Cargo.toml`,
  `README.md`, and `llms.txt`, and verify `just ci` and `cargo package --locked`.

## Related

- [kodecs-videotoolbox](/quest/m2/platform-hw-backends/kodecs-videotoolbox.md)
- [kodecs-mediafoundation](/quest/m2/platform-hw-backends/kodecs-mediafoundation.md)
- [kodecs-vkvideo](/quest/m2/platform-hw-backends/kodecs-vkvideo.md)
- [kodecs-mediacodec](/quest/m2/platform-hw-backends/kodecs-mediacodec.md)
