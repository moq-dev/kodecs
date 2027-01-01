kodecs is a MoQ-free Cargo workspace of media crates; `moq-dev/moq` depends on them by crates.io version. Land shared changes here first and develop downstream in `moq-dev/moq` via an unlanded `[patch.crates-io]` override before bumping. See `README.md` for crates and `VISION.md` for direction.

# Commands

Run recipes inside `nix develop --command`. Before pushing, run `nix develop --command just ci` (scoped like the merge queue to changed crates and their dependents; `just --list` shows all recipes, including `just test <crate>...`). Only Linux runs the full merge-queue gate (reference, semver, Miri), so a macOS or Windows `just ci` pass does not replace Linux; see `README.md` for Windows Git Bash setup.

# Rattle

Pure crates (codecs, containers, sans-IO protocols) run on native Rattle cores pinned by root `snek.toml`, with thin shells whose crates.io tarballs build offline with plain `cargo` and no `snek` (`just rattle-package`).

- **OOM atomicity**: `fallible_allocations` only proves no abort—never swallow OOM, return truncated `Ok`, or leave state half-mutated on allocation failure (allocate before mutating, or roll back).
- **Attached proofs & oracle-backed tests**: Attach `.antt` specs directly to shipped entry points. Rattle proofs stop at 64-bit MIR: test generated Rust (including SSE2/AVX2/NEON/wasm32 scalar-vs-SIMD and 32-bit parity) and thin shells against an oracle (interpreter cases or reference codec), never panic-only replay.
- **MIR freshness**: Never hand-merge `mir/` records; after editing `.rt`/`.antt`/recorded inputs or merging `origin/main`, rerun `just rattle-prove` on x86-64 or ARM64 Linux, or ARM64 macOS, and commit updated `mir/` records with the sources. `just rattle-check` verifies cached or public HTTPS objects (proving unpublished digests locally on those hosts); only protected `main` release uploads MIR.
- **Upstream issues**: File language, compiler, stdlib, SIMD/intrinsics, or prover gaps on `kixel-ai/rattle`, and `snek`, translation (`mir2rs`, `mir2llvm`), FFI, or packaging gaps on `kixel-ai/snek`.

# Rules

- **Clean room**: For all clean-room codecs and protocols (especially `kodecs-h264`, `kodecs-h265`, `kodecs-aac`, `kodecs-webrtc`), work from specs, papers, and permissively licensed code (e.g. OpenH264, edge264), keeping required notices. Never read x264, FFmpeg, GStreamer, or other copyleft source while writing code; benchmarking and differential testing against them is fine.
- **Bit-exact & strict scope**: Match reference specs/decoders bit-for-bit within scope (e.g. progressive 8-bit 4:2:0 up to High for H.264, Main for H.265) and return typed errors on malformed or out-of-scope inputs—never guess or silently conceal.
- **Hardware & FFI**: Hardware driver crates stay thin zero-C-header FFI wrappers over shared proven cores (`kodecs-h264`, `kodecs-h265`). On every error path and `Drop`, sync/fence in-flight GPU, DMA, and callback lifetimes before freeing or reusing memory and never leak slots/surfaces on recoverable driver errors. Hardware/live tests fail loudly when prerequisites are missing (never return early); run the matching hardware/Nightly recipe if the host has the prerequisite, else note the gap in the PR.
- **Benchmark codec hot paths**: When changing codec decode, encode, DSP, or SIMD hot paths, record before/after `just bench origin/main` speed comparisons—and `just compression` for H.264 encoder quality/bitrate changes—in PR `## Validation` before landing (see `just/nightly.just` for per-crate bench targets).

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
