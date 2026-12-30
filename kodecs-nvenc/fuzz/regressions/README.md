# Regressions

Inputs worth replaying, one file per input, in a directory named after its target (`nvdec_h264/`,
`nvdec_h265/`, `nvdec_av1/`, `nvenc_session/`). `fuzz::test::leaks_regressions` replays them on the
stable toolchain as part of `just test`, and under Miri as part of `just miri kodecs-nvenc`, every
check included, so a bug found by fuzzing stays fixed without anyone running the fuzzer again.

Each target starts with an input the fuzzer found and minimized against a defect planted to try the
target, named after the behavior that defect broke.

See [../README.md](../README.md) for the workflow.
