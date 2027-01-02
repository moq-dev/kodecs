# Extract portable sans-IO cores from all 9 hardware crates into native Rattle

## Goal

Extract every portable, OS-independent state machine, bitstream/framing
converter, codec parameter-set packer, SPA-pod wire codec, buffer-lease/DPB
slot manager, pixel-layout calculator, and policy module out of `kodecs`'s 9
platform hardware/OS crates (`kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`,
`kodecs-vaapi`, `kodecs-nvenc`, `kodecs-vkvideo`, `kodecs-mediacodec`,
`kodecs-mediafoundation`, `kodecs-videotoolbox`) into proven native Rattle
cores (`#![total]`, `#![never_panics]`, explicit `specs/Allows.antt`, zero
`unsafe` in `.rt`), immediately cutting ~15 kLoC of pure logic out of Rust
with zero upstream OS/FFI blockers.

Non-goals: rewriting the OS/GPU FFI calls (`dlopen`, `ioctl`, `mmap`, COM,
ObjC, Android NDK, Vulkan loader) themselves (owned by Phase 2 in
[hw-rattle-drivers](/quest/m3/hw-rattle-drivers/README.md) once
[kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240),
[kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241), and
[kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) land);
creating a speculative umbrella `kodecs-hw` crate (`VISION.md`); or breaking
published crate semver.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite):

- ✅ Split the 9 hardware/OS crates' Rattle migration into two clean phases:
  **Phase 1 (`m2/hw-portable-cores/`, one independent `[S]`/`[M]` quest per
  crate, unblocked now)** moves all pure portable logic into native `.rt`
  cores on pinned `snek`, while **Phase 2 (`m3/hw-rattle-drivers/`)** rewrites
  the OS/GPU FFI driver layers once upstream Rattle/snek FFI support lands.

Shared rules for every child quest:

- Add a crate-local `snek.toml`, `src/main.rt` (and `src/lib.rt` where shared),
  `specs/Allows.antt`, and `build.rs` (matching the existing Rattle crates),
  register the crate in `quest.toml` (`[tests.rattle]`, removing it from
  `[tests.rattle-package] exclude_units`, and `[tests.miri-*]`), wire its Rattle
  core into two-width (64-bit host + 32-bit `armv7`) Miri in `just/gate.just`
  (separating handwritten FFI `tier = "gate"` checks from `mir2rs`-only
  `tier = "nightly"` + pre-publish checks per
  [async-gate-tiers-miri-rattle-package](/quest/m1/async-gate-tiers-miri-rattle-package.md)),
  and prove `#![total]`, `#![never_panics]`, and zero `unsafe` in `.rt`.
- Extract cohesive state machines, wire/bitstream parsers, and layout engines
  rather than 1–5 line micro-helpers ping-ponging across Rust↔Rattle boundaries.
- Keep all OS/GPU FFI calls, `Drop` fencing, mock drivers, and live hardware
  tests intact while delegating all portable state/framing/packing logic to the
  proven `.rt` core.
- Run `just rattle-prove` on Linux, commit refreshed `mir/` records, and verify
  `nix develop --command just ci`, `just miri <crate>`, `just semver <crate>`
  (for published crates), `just rattle-package <crate>`, and the crate's
  matching hardware recipe where prerequisites exist.
