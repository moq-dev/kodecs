# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1](https://github.com/moq-dev/kodecs/compare/kodecs-vkvideo-v0.1.0...kodecs-vkvideo-v0.1.1) - 2027-01-02

### Added

- *(kodecs-vkvideo)* configurable encode queue depth and VA-API/Vulkan pipeline benchmarks ([#1085](https://github.com/moq-dev/kodecs/pull/1085))
- share H.264 and H.265 level selection and build Vulkan headers directly ([#1065](https://github.com/moq-dev/kodecs/pull/1065))
- *(kodecs-vkvideo)* decode H.264 and H.265 with Vulkan Video ([#1064](https://github.com/moq-dev/kodecs/pull/1064))

### Other

- *(h265)* optimize decode SIMD kernels for transform, deblocking, and MC ([#1083](https://github.com/moq-dev/kodecs/pull/1083))
- *(kodecs-vkvideo)* prove portable codec params, config, color, and session scheduling in Rattle ([#1077](https://github.com/moq-dev/kodecs/pull/1077))
