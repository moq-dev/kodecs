# [S] Fix kodecs-opus-harness SIMD encode oracle failure on aarch64

## Goal

`just ci` (`kodecs-opus-harness::encode::packets_match_libopus`) passes on
`aarch64` Linux (such as `azure-arm`) as well as `x86_64`, without weakening
`Oracle::Exact` or disabling the `libopus-1.6.1-simd` close-tier check.

## Plan

Found by [moq-dev/kodecs#328](https://github.com/moq-dev/kodecs/pull/328)
running `just ci` on `azure-arm` (`aarch64` Neoverse-V3 Linux) against
`origin/main` (`a0e9418`), after
[moq-dev/kodecs#285](https://github.com/moq-dev/kodecs/pull/285) added
`Implementation::LibopusSimd` to `Implementation::CHECKED` with
`Oracle::MIN_ENCODE_SNR = 25.0` measured on `x86_64`.

All nine SILK and hybrid specs fail `packets_match_libopus` for
`libopus-1.6.1-simd` against scalar `libopus-1.6.1` with 2.8–8.2 dB waveform
SNR (`silk-nb` 8.2 dB, `silk-wb` 6.8 dB, `silk-wb-stereo` 5.7 dB,
`silk-wb-60ms` 5.1 dB, `silk-dtx` 5.7 dB, `hybrid-swb` 6.5 dB, `hybrid-fb`
2.8 dB, `hybrid-fb-stereo` 4.6 dB, `hybrid-dtx` 2.8 dB), while all CELT specs
pass.

[The ARM investigation](https://github.com/moq-dev/kodecs/pull/331) isolated
floating-point contraction. Plain libopus 1.6.1 `./configure` matched the
harness SIMD packet bytes for all 15 specs. Both builds enable DOTPROD
dispatch and compile the float and NEON SILK sources together. Upstream
`opus_compare` rejected all nine SILK/hybrid comparisons against the
non-contracting scalar reference, so its verdict cannot replace waveform SNR.

- With `./configure --disable-asm --disable-rtcd --disable-intrinsics` and
  default contraction, all nine still matched the SIMD packet bytes.
- With `CFLAGS="-O2 -ffp-contract=off" ./configure` and SIMD enabled, all
  nine decoded exactly like the scalar reference. CELT reached at least
  48.8 dB. Changing the harness SIMD flags would also change the benchmark
  that measures libopus as shipped.

Keep the exact tier intact, mutation-test the chosen close encode check
against degraded audio, and run `nix develop --command just ci` on both
`aarch64` and `x86_64` Linux.
