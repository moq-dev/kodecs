# Fuzzing kodecs-nvenc

Coverage-guided fuzzing of `decode::Decoder` (`nvdec_h264`, `nvdec_h265`, `nvdec_av1`) and
`encode::Encoder` (`nvenc_session`) on the scripted drivers in `src/cuda/mock.rs`,
`src/decode/mock.rs`, and `src/encode/mock.rs`, so no GPU or NVIDIA library is needed.

Run from the workspace root.

```bash
nix develop --command just fuzz nvdec_h264
nix develop --command just fuzz nvenc_session
```

Extra arguments pass through to libFuzzer, so `just fuzz nvdec_h264 -- -max_total_time=300`
bounds a run, and `just fuzz --minimize nvdec_h264` shrinks the corpus instead.

## How it fits together

The target bodies are not in `fuzz_targets/`; they are in kodecs-nvenc's `fuzz` module
(`src/fuzz.rs`, `src/decode/fuzz.rs`, and `src/encode/fuzz.rs`), so `just test` replays them on
the pinned stable toolchain.

NVDEC parses the bitstream inside the driver, so an input is a script rather than a bitstream.
For the decoder it lists access units, flushes, and new streams sharing a pool, and for each the
callbacks the driver makes: sequence headers of any format, pictures decoded into any surface,
and pictures shown in any order. For the encoder it opens up to three sessions and submits,
receives, flushes, and changes the bitrate over buffers they share. Both can fail any driver or
CUDA call whose status the crate reads. `Fuzz::step` in each file documents the bytes.

`just fuzz` regenerates `seeds/` from the `SEEDS` in those files before each run.

## What the targets assert

Nothing panics or overflows. The scripted drivers check every call: each object named is one they
handed out, no surface is decoded into while a copy reads it, no decoder is reconfigured or
destroyed with a surface mapped, no input is mapped twice or unregistered while mapped, and each
output is read once.

Each body predicts results with a model of its own. A call that can succeed does unless a driver
call failed, and one that cannot is refused. Every picture has the size, contents, and timestamp or
bytes the script gave it, in order, even after its decoder is gone. Unless a call failed, nothing is
left alive at the end, and decoders and mapped surfaces stay within the pool and queue.

LeakSanitizer is off, as the crate leaks what a driver may still use after a failure.

## When something fails

Fix the bug, then commit the input under `regressions/<target>/`, which
`fuzz::test::leaks_regressions` replays as part of the normal test suite and `just miri kodecs-nvenc`.
