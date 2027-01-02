# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-videotoolbox-v0.1.0...kodecs-videotoolbox-v0.2.0) - 2027-01-02

### Added

- share H.264 and H.265 level selection and build Vulkan headers directly ([#1065](https://github.com/moq-dev/kodecs/pull/1065))
- *(videotoolbox)* [**breaking**] pipeline hardware encode and decode ([#1068](https://github.com/moq-dev/kodecs/pull/1068))

### Other

- *(h265)* optimize decode SIMD kernels for transform, deblocking, and MC ([#1083](https://github.com/moq-dev/kodecs/pull/1083))
- *(kodecs-vkvideo)* prove portable codec params, config, color, and session scheduling in Rattle ([#1077](https://github.com/moq-dev/kodecs/pull/1077))
- *(h264)* filter full edges and reduce residual parsing overhead ([#1059](https://github.com/moq-dev/kodecs/pull/1059))
- *(kodecs-h265)* pool decoder buffers and bound native code size ([#1053](https://github.com/moq-dev/kodecs/pull/1053))
- *(kodecs-videotoolbox)* prove portable framing and decoder state in Rattle ([#1051](https://github.com/moq-dev/kodecs/pull/1051))
