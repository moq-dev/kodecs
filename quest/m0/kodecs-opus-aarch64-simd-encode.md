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

- **Rule out a `build.rs` mismatch first**: reproduce on `aarch64` and compare
  `kodecs-opus-harness/build.rs`'s `aarch64` SIMD defines/sources/flags against
  a plain `./configure` build of libopus 1.6.1 on the same host (checking FMA
  contraction, `OPUS_ARM_MAY_HAVE_DOTPROD`, and `SILK_SOURCES_ARM_NEON_INTR` /
  `SILK_SOURCES_FLOAT` interaction). If `build.rs` diverges from `./configure`,
  fix `build.rs` and confirm `packets_match_libopus` passes.
- **If upstream C libopus NEON genuinely shifts SILK phase/pitch**: confirm
  that a plain `./configure` build of libopus 1.6.1 exhibits the same low
  waveform SNR against scalar C libopus while passing `opus_compare`
  perceptually. Then fix `kodecs-opus-harness`'s `Oracle::Close` encode check
  (for example gating SILK/hybrid close encodes with `opus_compare` or a
  phase-tolerant metric rather than raw waveform SNR) with a mutation check
  showing degraded encodes still fail.
- Verify `nix develop --command just ci` passes on both `aarch64` Linux and
  `x86_64` Linux.
