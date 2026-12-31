kodecs is a Cargo workspace of media crates useful without MoQ; `moq-dev/moq` depends on them by crates.io version. See `README.md` for the crates and `VISION.md` for direction.

# Commands

Run recipes inside the Nix dev shell. Before pushing, run `nix develop --command just ci` for Rattle MIR checks/offline packaging, lint, formatting, compilation (including `wasm32` and Windows cross-checks), tests, doctests, public API semver, and Miri on Linux. Like the merge queue, it scopes to crates changed since the merge base with `origin/main` and their dependents; changes to `flake.nix`, `flake.lock`, or files in `quest.toml`'s `invalidate_all` and `shell` lists select the full gate. Nightly runs `just ci --all --no-cache --no-phases`, `just reference`, `just sanitize`, `just interop`, `just semver`, and `just bench`. Use `just test <crate>...` for specific crates and `just --list` for all recipes.

On Windows (no Nix), run `just` from Git Bash with the tools Nightly's `windows` job pins on PATH. The merge queue gates on Linux only, so a Windows `just ci` pass does not replace Linux.

## Rattle

Root `snek.toml` pins the release, compiler, stdlib, and default test targets. Keep every native `.rt` core `#![total]`, `#![never_panics]`, and free of `unsafe`; require `specs/Allows.antt` (`no_more` on zero-alloc hot paths, `fallible_allocations` on dynamic cores) on every new Rattle crate and never weaken an existing crate's allowances. Keep the Rust shell thin under `#![deny(unsafe_code)]` / `#[forbid(unsafe_code)]` (isolating only the private `mir2rs` runtime) and preserve `RefUnwindSafe` on public wrappers around opaque `mir2rs` handles. Rattle proofs stop at 64-bit MIR: test the generated Rust (including scalar/SIMD/32-bit parity) and thin Rust shell separately.

After editing `.rt`/`.antt`, run `just rattle-prove` on x86-64 or ARM64 Linux (e.g. `azure-arm`) and commit updated `mir/` records with the sources. `just rattle-check` verifies cached or public HTTPS objects (proving unpublished digests locally on Linux); only protected `main` release uploads MIR. `just rattle-package` verifies materialized crates.io archives build and test offline without `snek`.

File upstream GitHub issues for any language, compiler, stdlib, SIMD/intrinsics, or prover gaps on `kixel-ai/rattle`, and for `snek`, translation (`mir2rs`, `mir2llvm`), FFI, or packaging gaps on `kixel-ai/snek` (include the `kodecs` crate/PR, use-case, and workaround).

# Rules

- **MoQ-free**: No crate here depends on a MoQ crate or MoQ concept; code needing one stays in `moq-dev/moq` (reusable non-MoQ crates such as `kio` are fine).
- **Rattle cores, thin FFI shells**: Pure-Rust crates (codecs, containers, sans-IO protocols) run on native Rattle cores with thin `#[forbid(unsafe_code)]` Rust shells whose crates.io tarballs build offline with plain `cargo` and no `snek`. Hardware driver crates (Linux `dlopen`/ioctl and platform/Vulkan video, audio, and capture frameworks) stay thin zero-C-header FFI wrappers over shared proven cores (`kodecs-h264`, `kodecs-h265`).
- **No handwritten `unsafe` in pure crates**: Add no new handwritten `unsafe` SIMD in non-FFI crates (prove kernels in Rattle; any remaining handwritten `unsafe` wrapper states its memory contract, and tests force both SSE2 and AVX2 paths bit-for-bit against a scalar twin).
- **Clean room**: For all clean-room codecs and protocols (especially `kodecs-h264`, `kodecs-h265`, `kodecs-aac`, `kodecs-webrtc`), work from specs, papers, and permissively licensed code (e.g. OpenH264, edge264), keeping required notices. Never read x264, FFmpeg, GStreamer, or other copyleft source while writing code; benchmarking and differential testing against them is fine.
- **Bit-exact, fail loud, prune freely**: Return typed errors on malformed or out-of-scope inputs (e.g. `kodecs-h264` decodes progressive 8-bit 4:2:0 up to High bit-for-bit against reference and rejects anything outside scope)—never silently guess. Prefer breaking `0.x` APIs and deleting dead compat layers, fat shells, or workarounds over bolting onto them.
- **Benchmark codec hot paths**: When changing codec decode, encode, DSP, or SIMD hot paths, run before/after `swole` speed comparisons against the merge base (`just bench origin/main -- -p <bench-crate>` using `kodecs-h264-harness` / `kodecs-h264-reference` for H.264 decode, `just fetch` + `just bench origin/main -- -p kodecs-h264-reference --features encode-bench --bench encode` or `just compression speed` on both trees for H.264 encode, `kodecs-opus` / `kodecs-opus-harness`, `kodecs-aac-harness`, `kodecs-aec-harness`, or any new bench target added for `kodecs-h265` / `kodecs-yuv`) and record the numbers in PR `## Validation` before landing. For H.264 encoder changes that affect quality or bitrate behavior, also compare `just compression` on `origin/main` and the branch.
- **Cross-repo changes**: Land here first. Develop in `moq-dev/moq` with a `[patch.crates-io]` override that never lands, then bump the published version there.
- **Hardware and live tests**: Tests needing a GPU, `vivid`, `vicodec`, or live loopback peers stay `#[ignore = "requires ..."]` (never run by the merge queue) and fail loudly rather than returning early when their prerequisite is missing. When changing FFI, hardware, H.264, or interop code, run the matching hardware/Nightly recipe if the host has the prerequisite; otherwise note the gap in the PR.

# Upstreams & Downstreams

- **Upstreams**: `kixel-ai/rattle`, `kixel-ai/snek`, `kixel-ai/klaw`, `kixel-ai/swole`, `kixel-ai/quest`.
- **Downstreams**: `moq-dev/moq` (crates.io), `kixel-ai/kixel.ai` (private).

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
