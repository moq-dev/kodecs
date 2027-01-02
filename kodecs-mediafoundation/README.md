# kodecs-mediafoundation

H.264 and H.265 hardware video through Windows Media Foundation, using the
`windows` crate directly with no C headers or `bindgen`.

- `Encoder` runs the GPU vendor's encoder on packed or strided NV12 from memory,
  or on Direct3D 11 textures without a copy. It reports the rate control the
  driver accepted, and `set_bitrate` changes the bitrate without
  reopening or asking for a keyframe.
- `Decoder` decodes on the GPU into NV12 textures of its own, cropped to the
  visible picture. `Texture::to_nv12` copies one to memory. H.265 needs
  Microsoft's HEVC Video Extensions.
  Interlaced H.264 stays woven, and `DecodedFrame::interlaced` reports the pictures
  Media Foundation marks. H.265 coded as separate fields is refused.

Access units are Annex B. Both sessions may hold pictures back, so each call
returns every output that is ready and `flush` returns the rest. Timestamps come
back unchanged. Sessions block and stay on the thread that opened them,
which must not be in a single-threaded COM apartment, such as a window's.

Other targets compile only the configuration types.

## Building

The published crate includes the Rust generated from the Rattle policy core.
It builds offline with plain Cargo once dependencies are cached. Git builds
use Python 3.11+ and the workspace's pinned `snek` to fetch verified MIR or
use a locally proven copy. Run `nix develop --command just rattle-check`
before building from Git. For Windows, see the repository's Git Bash setup.

The generated Rust requires matching alignment for `u64` and `f64` (4 or 8
bytes on 32-bit, 8 bytes on 64-bit). 32-bit x86 requires SSE2. Linux runs
the portable policy tests under Miri for x86-64 and Armv7.
