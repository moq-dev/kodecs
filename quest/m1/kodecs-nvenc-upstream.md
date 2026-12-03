# [XS] kodecs-nvenc has every upstream fix it needs

## Goal

kodecs-nvenc carries every fix
[ViliamVadocz/nvidia-video-codec-sdk](https://github.com/ViliamVadocz/nvidia-video-codec-sdk)
has landed since the last check, each ported with its test or recorded as not
applying, and `kodecs-nvenc/README.md`'s `Upstream` section names the newest upstream
commit checked.

## Plan

Moved from moq-dev/moq's vendor sync (`quest/m3/vendor-sync/nvenc.md`) with
the crate. Each run:

- Compare upstream's default branch, plus its security advisories, against the
  last checked commit. Port an XS security or correctness fix with its
  regression test, or record why it does not apply. Plan anything larger, and
  any upstream feature worth having, as its own quest. Skip dependency bumps.
- Check for a Video Codec SDK newer than 13.1, against moq-video's
  low-latency H.264/H.265 NV12 encoder and its live decoder. Driver security
  fixes belong in the installed driver, which kodecs-nvenc loads but does not vendor.
- Record the newest upstream commit checked in the README's `Upstream`
  section.

The README's `Upstream` section records the last check.

## Scheduled

- 2027-01-15 - with the kodecs-rtmp upstream check; upstream has been dormant since the last check
