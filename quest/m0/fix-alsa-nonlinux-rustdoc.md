# [XS] Gate kodecs-alsa crate-level rustdoc on Linux

## Goal

`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked` passes on Windows and macOS as well as Linux, restoring Nightly's `Windows` job.

## Plan

Found in [moq-dev/kodecs#333](https://github.com/moq-dev/kodecs/pull/333) while checking Nightly run [49173919434](https://github.com/moq-dev/kodecs/actions/runs/49173919434). Culprit: [moq-dev/kodecs#296](https://github.com/moq-dev/kodecs/pull/296) (`ad3a043`) added unconditional `//!` crate-level intra-doc links in `kodecs-alsa/src/lib.rs` to Linux-only items (`load`, `load_from`, `PCM::open`, `pcm::HwParams`, `pcm::SwParams`, `PCM::io_checked`, `card::Iter`, `ctl::DeviceIter`, `device_name::HintIter`), which fail `cargo doc` off Linux because the crate is empty there.

- Replace the unconditional `//!` crate doc in `kodecs-alsa/src/lib.rs` with `#![cfg_attr(not(target_os = "linux"), doc = "Linux ALSA PCM streams and device enumeration, available only on Linux.")]` and `#![cfg_attr(target_os = "linux", doc = r#"..."#)]`, matching `kodecs-pipewire/src/lib.rs` and `kodecs-v4l/src/lib.rs`.
- Verify `nix develop --command just ci` on Linux and `RUSTDOCFLAGS="-D warnings" cargo doc -p kodecs-alsa --no-deps --all-features --locked` on a non-Linux host (such as `mini` or `windows`).
