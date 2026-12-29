# Vision

Bury the legacy C media stack—FFmpeg, OpenH264, x264, libopus, Emscripten
polyfills, and C-header FFI builds—with one MoQ-independent family of
permissively licensed crates (`kodecs-*`) built on proven Rattle cores for Rust,
WebAssembly, and native FFI. Beat C on safety, latency, footprint, and
maintainability without giving up speed.

## North-Star Bets

- **Delete C/FFmpeg across native and web.** Own the codecs, audio DSP,
  containers, and sans-IO protocols we rely on (`h264`, `h265`, `opus`, `aac`,
  `aec`, `yuv`, `mp4`, `flv`, `mpegts`, `rtmp`, `srt`, `rtsp`, `webrtc`) so
  native and browser apps drop FFmpeg, OpenH264, MP4Box.js, and `@moq/libav`.
  Never dodge a codec over patents, and never treat an existing C library as a
  permanent ceiling when a proven Rattle core eliminates C toolchains, memory
  unsafety, or multi-megabyte WASM polyfills—including software H.265 decode
  and future AV1/VP9 cores where gaps remain.
- **Prove everything provable; make mistakes cheap before `main`.** Write every
  pure core in native Rattle (`#![total]`, `#![never_panics]`, zero `unsafe` in
  `.rt`, explicit `specs/Allows.antt` zero-alloc/OOM-free proofs, and semantic
  `.antt` invariants), shrinking Rust shells to thin `#[forbid(unsafe_code)]`
  adapters and retiring Verus and the last handwritten `unsafe` SIMD. Backstop
  everything outside MIR proofs (`mir2rs`, FFI wrappers, encoder heuristics,
  32-bit targets) with Miri, ASan/LSan, `klaw` exhaustive models, differential
  oracles, cross-arch fuzzing, mutation testing, and gated binary/WASM size
  budgets so agents can iterate aggressively without fear.
- **One proven core across native, WASM, and all hardware backends.** Compile
  one `.rt` core to offline crates.io Rust (`mir2rs`), executed and
  size-budgeted `wasm32 +simd128`, and direct native/C-ABI FFI (`mir2llvm` +
  translation validation) so non-Rust users can drop C libraries too. Own
  **all** platform hardware video, audio, and capture backends—video codecs
  (VA-API, NVENC/NVDEC, V4L2, Vulkan Video, VideoToolbox, MediaFoundation,
  MediaCodec), audio I/O (ALSA, PipeWire, CoreAudio, WASAPI, AAudio), and
  camera/device capture (V4L2, AVFoundation, MediaFoundation capture,
  Camera2)—as thin zero-header FFI shells over shared proven stateless cores
  (bitstreams, generic `Dpb<H>`).
- **Real-time speed and quality: beat C outright, latency first.** OpenH264 is
  already behind us; target beating x264's live/zerolatency presets and
  FFmpeg's decoders on speed, BD-rate-at-latency, and footprint via
  macroblock-streaming decode, deterministic multi-core live encode, zero-delay
  coding tools (High 8x8dct, multi-ref/LTR, adaptive quant), zero-alloc
  parsing, and pipelined zero-copy GPU rings—tracked on continuously refreshed
  benchmarks.
- **Ship the cleanest long-term architecture ASAP; prune and rewrite
  ruthlessly.** Runtime loading keeps hardware default-on with zero C headers.
  Break `0.x` and fork APIs freely to make misuse impossible rather than
  nursing compatibility shims; expose shared primitives (`Dpb<H>`) publicly—if
  it feels wrong to expose, fix it. Delete dead layers, fat Rust shells,
  workaround glue, and split layouts as we iterate rather than bolting onto
  weak foundations.

## Scope Guardrails

- **Real-time encoding only.** No B-frame encoding, multi-frame lookahead /
  mb-tree, or offline VOD encoder modes (container recording/indexing like
  `kodecs-mp4` and zero-delay live quality tools stay in scope).
- **No speculative umbrella crates.** Reject wrapper crates (`kodecs-media`,
  `kodecs-dlopen`, `kodecs-rtp`) unless they delete real duplication.
- **Lean, deterministic core codecs.** Keep core codec crates weight-free and
  kilobyte-scale (skip Opus DRED, Deep PLC, OSCE, LACE/NoLACE, and neural BWE
  inside core codecs).
- **No c2rust messes or permanent dual-stack crutches.** Never ship
  unmaintainable C ports, expand Verus, or leave temporary migration layers
  unretired.
- **Right-target web only.** Target `wasm32 +simd128` via `mir2rs` (skip
  `mir2js`/`mir2wasmgc`); keep npm/JS packaging in `moq-dev/moq`.
- **Bit-exact and fail loud; no vanity busywork.** Reject malformed or
  out-of-scope inputs with typed errors—never silent fallbacks. Skip LoC
  targets and social/launch tasks.
