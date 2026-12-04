# [M] Benchmark kodecs-h264 decoding on real camera and screen captures from x264 and hardware encoders

## Goal

`just bench` decodes, beside the conformance streams the decoder harness
benchmarks, real camera and screen captures encoded by x264 and by hardware encoders (NVENC, VideoToolbox, VA-API)
at Baseline, Main, and High, 720p and 1080p, including single-slice and
many-slice live streams, through every decoder the harness benchmarks. Every
clip, raw and encoded, is free to redistribute and fetched by URL and sha256
through `inputs.txt`, as the conformance streams are; the
[encoder harness](/quest/m2/kodecs-h264/harness.md) reuses the raw captures as input.

## Plan

Decided 2026-12-01 (maintainer, /quest-run): ✅ Backblaze B2 (rejected: GitHub release, R2)

- Host the clips in a public B2 bucket, where Kixel has credits. Kixel's Bitwarden
  Secrets Manager holds B2 application keys (`b2-key-id`/`b2-key` and
  `b2-us-east-key-id`/`b2-us-east-key`, read with `bws`) that can create buckets and
  keys but not write files, so the implementing agent creates the public bucket and a
  key scoped to it for the uploads, then deletes that key: the `bws` machine account is
  read-only, and `just fetch` downloads the clips by public URL, so nothing new is stored.
- The conformance streams are mostly QCIF and CIF from 2003-2008 encoders, so
  they say little about live 720p and 1080p decoding; these clips are the
  numbers the [decoder](/quest/m1/kodecs-h264/decoder/README.md) is tuned on.
- Raw sources must be free to redistribute: check each clip's license (Xiph's
  test media, CC BY films such as Tears of Steel), and record screen captures
  for the purpose (an IDE, slides, scrolling text, a game) under CC0.
- x264 clips can be encoded reproducibly from a pinned x264 in the dev shell;
  hardware encoders' output depends on the GPU and driver, so encode those once
  on hosts that have them (`every-host --list`) and host the result.
- List the clips in `inputs.txt` beside the conformance archives (each pinned by sha256,
  downloaded by `just fetch`), and generalize the harness's conformance archive reader
  into a clip that is a bitstream alone, without a reference output, rather than adding
  a second fetch path. Ship each in a format `just fetch` unpacks, or teach it bare files.
- Keep the clips out of what `just ci` fetches, as the fuzz targets skip the conformance
  archives, so only the recipes that read them (`just bench`) download them.

## Required

- [Harness](/quest/m1/kodecs-h264/harness.md) - the decode bench, conformance archives, and fetching this extends
